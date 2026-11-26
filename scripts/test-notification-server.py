#!/usr/bin/env python3
"""A test notification server for the Linux real-app check (DECISIONS D79).

Runs inside dbus-run-session, owns org.freedesktop.Notifications on that
private session bus, writes every Notify call as a JSON line to --log, and
answers a click the check asks for in --control (one JSON object per line,
{"invoke": <id>, "action": "default", "token": "<activation token>"}) with
ActivationToken, ActionInvoked and NotificationClosed, as GNOME Shell does.
Then it runs the command after "--" on the same bus and exits with it.

It is not a desktop notification server and shows nothing. It refuses to run
on the login session's bus or where another server already owns the name, so
it never stands in for the user's real one.

  dbus-run-session -- python3 -I scripts/test-notification-server.py \
      --log notify.jsonl --control control.jsonl [--capabilities actions,body,body-markup] -- <command>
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

NAME = "org.freedesktop.Notifications"
PATH = "/org/freedesktop/Notifications"
INTERFACE = """
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities"><arg type="as" direction="out"/></method>
    <method name="Notify">
      <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
      <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/>
    </method>
    <method name="CloseNotification"><arg type="u" direction="in"/></method>
    <method name="GetServerInformation">
      <arg type="s" direction="out"/><arg type="s" direction="out"/>
      <arg type="s" direction="out"/><arg type="s" direction="out"/>
    </method>
    <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
    <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
    <signal name="ActivationToken"><arg type="u"/><arg type="s"/></signal>
  </interface>
</node>
"""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--log", required=True)
    parser.add_argument("--control", required=True)
    parser.add_argument("--capabilities", default="actions,body,body-markup,persistence")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        sys.exit("test-notification-server: no command after --")

    address = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
    runtime = os.environ.get("XDG_RUNTIME_DIR", "")
    if not address or (runtime and address == "unix:path=" + os.path.join(runtime, "bus")):
        sys.exit("test-notification-server: run it inside dbus-run-session, never on the login session's bus")

    log = open(args.log, "a", buffering=1, encoding="utf-8")

    def write(entry):
        entry["at"] = int(time.time() * 1000)
        log.write(json.dumps(entry, ensure_ascii=False) + "\n")

    capabilities = [name for name in args.capabilities.split(",") if name]
    shown = {}
    next_id = [0]
    connection = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    loop = GLib.MainLoop()
    state = {"child": None, "status": 1, "control": 0}

    def emit(signal, signature, values):
        connection.emit_signal(None, PATH, NAME, signal, GLib.Variant(signature, values))

    def on_call(_connection, sender, _path, _interface, method, parameters, invocation):
        if method == "GetCapabilities":
            invocation.return_value(GLib.Variant("(as)", (capabilities,)))
        elif method == "GetServerInformation":
            invocation.return_value(GLib.Variant("(ssss)", ("rhythm-test-notification-server", "Rhythm tests", "1", "1.2")))
        elif method == "Notify":
            app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout = parameters.unpack()
            if replaces_id and replaces_id in shown:
                notification_id = replaces_id
            else:
                next_id[0] += 1
                notification_id = next_id[0]
            shown[notification_id] = summary
            write({
                "event": "notify", "id": notification_id, "sender": sender, "app_name": app_name,
                "replaces_id": replaces_id, "app_icon": app_icon, "summary": summary, "body": body,
                "actions": actions, "hints": {key: str(value) for key, value in hints.items()},
                "expire_timeout": expire_timeout,
            })
            invocation.return_value(GLib.Variant("(u)", (notification_id,)))
        elif method == "CloseNotification":
            (notification_id,) = parameters.unpack()
            if shown.pop(notification_id, None) is not None:
                emit("NotificationClosed", "(uu)", (notification_id, 3))
            write({"event": "close", "id": notification_id})
            invocation.return_value(None)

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
            notification_id = int(request["invoke"])
            action = request.get("action", "default")
            token = request.get("token")
            if token:
                emit("ActivationToken", "(us)", (notification_id, token))
            emit("ActionInvoked", "(us)", (notification_id, action))
            shown.pop(notification_id, None)
            emit("NotificationClosed", "(uu)", (notification_id, 2))
            write({"event": "invoked", "id": notification_id, "action": action, "token": bool(token)})
        return True

    def on_exit(_pid, status):
        state["status"] = os.waitstatus_to_exitcode(status) if hasattr(os, "waitstatus_to_exitcode") else status
        loop.quit()

    def on_acquired(_connection, _name):
        write({"event": "ready", "capabilities": capabilities})
        child = subprocess.Popen(command)
        state["child"] = child
        GLib.child_watch_add(GLib.PRIORITY_DEFAULT, child.pid, on_exit)
        GLib.timeout_add(100, read_control)

    def on_lost(_connection, _name):
        write({"event": "refused", "reason": "another server owns the name"})
        if state["child"] is None:
            sys.stderr.write("test-notification-server: " + NAME + " is taken; this is not a private bus\n")
            state["status"] = 1
            loop.quit()

    node = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    # PyGObject 3.52 renamed the closure form; older ones only have register_object.
    register = getattr(connection, "register_object_with_closures2", None) or connection.register_object
    register(PATH, node.interfaces[0], on_call, None, None)
    Gio.bus_own_name_on_connection(connection, NAME, Gio.BusNameOwnerFlags.DO_NOT_QUEUE, on_acquired, on_lost)
    loop.run()
    log.close()
    sys.exit(state["status"])


if __name__ == "__main__":
    main()
