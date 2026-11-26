#!/usr/bin/env python3
"""A test StatusNotifierWatcher and host for the Linux real-app check (DECISIONS D80).

Runs inside dbus-run-session and owns org.kde.StatusNotifierWatcher on that
private session bus with a host registered, as GNOME's AppIndicator extension
does. Every item that registers is written to --log as JSON lines, with its
StatusNotifierItem properties and its menu (com.canonical.dbusmenu). The check
asks for host actions in --control, one JSON object per line:

  {"menu": "<label>"}        a click on the item's menu entry with that label
                             (AboutToShow, then Event "clicked", as a host does)
  {"activate": true}         the item's Activate(0, 0)
  {"host": false | true}     the host goes away / comes back
                             (IsStatusNotifierHostRegistered and its signals)
  {"watcher": false | true}  the watcher's name is released / owned again
                             (the extension turned off and on)

Then it runs the command after "--" on the same bus and exits with it.

It shows nothing. It refuses to run on the login session's bus or where another
watcher already owns the name, so it never stands in for the user's panel.

  dbus-run-session -- python3 -I scripts/test-status-notifier-host.py \
      --log tray.jsonl --control control.jsonl [--no-host] [--no-watcher] -- <command>
"""
import argparse
import json
import os
import subprocess
import sys
import time

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "org.kde.StatusNotifierWatcher"
PATH = "/StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
MENU = "com.canonical.dbusmenu"
INTERFACE = """
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
    <method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
    <signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
    <signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
    <signal name="StatusNotifierHostRegistered"/>
    <signal name="StatusNotifierHostUnregistered"/>
  </interface>
</node>
"""


def labels(layout):
    """The menu's entries, depth first: (id, label, enabled, visible, children)."""
    entry_id, properties, children = layout
    entries = []
    label = properties.get("label")
    if label is not None or properties.get("type") == "separator":
        entries.append({
            "id": entry_id, "label": label, "type": properties.get("type", "standard"),
            "enabled": properties.get("enabled", True), "visible": properties.get("visible", True),
        })
    for child in children:
        entries.extend(labels(child))
    return entries


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--log", required=True)
    parser.add_argument("--control", required=True)
    parser.add_argument("--no-host", action="store_true", help="a watcher without a host")
    parser.add_argument("--no-watcher", action="store_true", help="start without owning the watcher's name")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        sys.exit("test-status-notifier-host: no command after --")

    address = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
    runtime = os.environ.get("XDG_RUNTIME_DIR", "")
    if not address or (runtime and address == "unix:path=" + os.path.join(runtime, "bus")):
        sys.exit("test-status-notifier-host: run it inside dbus-run-session, never on the login session's bus")

    log = open(args.log, "a", buffering=1, encoding="utf-8")

    def write(entry):
        entry["at"] = int(time.time() * 1000)
        log.write(json.dumps(entry, ensure_ascii=False) + "\n")

    connection = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    loop = GLib.MainLoop()
    state = {"child": None, "status": 1, "control": 0, "host": not args.no_host, "owner": None, "owned": False}
    items = {}  # "bus/path" -> {"bus", "path", "watch"}

    def emit(signal, values=None):
        connection.emit_signal(None, PATH, NAME, signal, values)

    def call(bus, path, interface, method, parameters, reply_type, done):
        def finished(source, result):
            try:
                done(source.call_finish(result).unpack(), None)
            except GLib.Error as error:
                done(None, error.message)
        connection.call(bus, path, interface, method, parameters, GLib.VariantType.new(reply_type) if reply_type else None,
                        Gio.DBusCallFlags.NONE, 5000, None, finished)

    def forget(key, why):
        item = items.pop(key, None)
        if item is None:
            return
        Gio.bus_unwatch_name(item["watch"])
        if state["owned"]:
            emit("StatusNotifierItemUnregistered", GLib.Variant("(s)", (key,)))
        write({"event": "item-gone", "item": key, "why": why})

    def describe(key):
        item = items.get(key)
        if item is None:
            return

        def properties(values, error):
            if error:
                write({"event": "item-properties", "item": key, "error": error})
                return
            (values,) = values
            wanted = ["Id", "Category", "Status", "Title", "IconName", "IconThemePath", "Menu", "ItemIsMenu"]
            seen = {name: values[name] for name in wanted if name in values}
            icon = seen.get("IconName", "")
            folder = seen.get("IconThemePath", "")
            candidates = [icon, icon + ".png", os.path.join(folder, icon), os.path.join(folder, icon + ".png")] if icon else []
            seen["icon_file"] = next((path for path in candidates if path and os.path.isfile(path)), None)
            item["menu"] = seen.get("Menu")
            write({"event": "item-properties", "item": key, "properties": seen})
            if item["menu"]:
                layout(key, lambda entries, error: write({"event": "menu", "item": key, "entries": entries, "error": error}))

        call(item["bus"], item["path"], "org.freedesktop.DBus.Properties", "GetAll", GLib.Variant("(s)", (ITEM,)), "(a{sv})", properties)

    def layout(key, done):
        item = items[key]
        call(item["bus"], item["menu"], MENU, "GetLayout", GLib.Variant("(iias)", (0, -1, [])), "(u(ia{sv}av))",
             lambda value, error: done(labels(value[1]) if value else None, error))

    def on_call(_connection, sender, _path, _interface, method, parameters, invocation):
        if method == "RegisterStatusNotifierItem":
            (service,) = parameters.unpack()
            bus, path = (sender, service) if service.startswith("/") else (service, "/StatusNotifierItem")
            key = bus + path
            if key not in items:
                watch = Gio.bus_watch_name_on_connection(connection, bus, Gio.BusNameWatcherFlags.NONE, None,
                                                         lambda _c, _n, key=key: forget(key, "name vanished"))
                items[key] = {"bus": bus, "path": path, "watch": watch, "menu": None}
            write({"event": "item-registered", "item": key, "sender": sender, "service": service})
            emit("StatusNotifierItemRegistered", GLib.Variant("(s)", (key,)))
            invocation.return_value(None)
            GLib.timeout_add(300, lambda: describe(key) and False)
        elif method == "RegisterStatusNotifierHost":
            invocation.return_value(None)

    def on_property(_connection, _sender, _path, _interface, name):
        if name == "RegisteredStatusNotifierItems":
            return GLib.Variant("as", list(items))
        if name == "IsStatusNotifierHostRegistered":
            return GLib.Variant("b", state["host"])
        if name == "ProtocolVersion":
            return GLib.Variant("i", 0)
        return None

    def click(key, label):
        def found(entries, error):
            match = next((entry for entry in entries or [] if entry["label"] == label), None)
            if match is None:
                write({"event": "menu-click", "item": key, "label": label, "error": error or "no such entry", "entries": entries})
                return
            item = items[key]
            call(item["bus"], item["menu"], MENU, "AboutToShow", GLib.Variant("(i)", (0,)), "(b)", lambda _v, _e: None)
            data = GLib.Variant("(isvu)", (match["id"], "clicked", GLib.Variant("s", ""), int(time.time()) & 0xFFFFFFFF))
            call(item["bus"], item["menu"], MENU, "Event", data, None,
                 lambda _v, error: write({"event": "menu-click", "item": key, "label": label, "id": match["id"], "error": error}))
        layout(key, found)

    def own():
        state["owner"] = Gio.bus_own_name_on_connection(connection, NAME, Gio.BusNameOwnerFlags.DO_NOT_QUEUE, on_acquired, on_lost)

    def release():
        if state["owner"] is not None:
            Gio.bus_unown_name(state["owner"])
            state["owner"] = None
        state["owned"] = False
        for key in list(items):
            forget(key, "watcher released")
        write({"event": "watcher", "owned": False})

    def read_control():
        try:
            with open(args.control, encoding="utf-8") as control:
                control.seek(state["control"])
                lines = control.readlines()
                state["control"] = control.tell()
        except FileNotFoundError:
            return True
        for line in lines:
            if not line.strip():
                continue
            request = json.loads(line)
            if "menu" in request or "activate" in request:
                if not items:
                    write({"event": "menu-click" if "menu" in request else "activate", "error": "no item"})
                    continue
                key = next(iter(items))
                if "menu" in request:
                    click(key, request["menu"])
                else:
                    item = items[key]
                    call(item["bus"], item["path"], ITEM, "Activate", GLib.Variant("(ii)", (0, 0)), None,
                         lambda _v, error, key=key: write({"event": "activate", "item": key, "error": error}))
            elif "host" in request:
                state["host"] = bool(request["host"])
                if state["owned"]:
                    emit("StatusNotifierHostRegistered" if state["host"] else "StatusNotifierHostUnregistered")
                write({"event": "host", "registered": state["host"]})
            elif "watcher" in request:
                if request["watcher"] and state["owner"] is None:
                    own()
                elif not request["watcher"]:
                    release()
        return True

    def on_exit(_pid, status):
        state["status"] = os.waitstatus_to_exitcode(status) if hasattr(os, "waitstatus_to_exitcode") else status
        loop.quit()

    def start():
        if state["child"] is None:
            write({"event": "ready", "host": state["host"], "watcher": state["owned"]})
            child = subprocess.Popen(command)
            state["child"] = child
            GLib.child_watch_add(GLib.PRIORITY_DEFAULT, child.pid, on_exit)
            GLib.timeout_add(100, read_control)

    def on_acquired(_connection, _name):
        state["owned"] = True
        write({"event": "watcher", "owned": True, "host": state["host"]})
        if state["host"]:
            emit("StatusNotifierHostRegistered")
        start()

    def on_lost(_connection, _name):
        state["owned"] = False
        if state["child"] is None:
            write({"event": "refused", "reason": "another watcher owns the name"})
            sys.stderr.write("test-status-notifier-host: " + NAME + " is taken; this is not a private bus\n")
            state["status"] = 1
            loop.quit()

    node = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    # PyGObject 3.52 renamed the closure form; older ones only have register_object.
    register = getattr(connection, "register_object_with_closures2", None) or connection.register_object
    register(PATH, node.interfaces[0], on_call, on_property, None)
    if args.no_watcher:
        start()
    else:
        own()
    loop.run()
    log.close()
    sys.exit(state["status"])


if __name__ == "__main__":
    main()
