-- 기기 동기화 (B24; PHASE5-PLAN §2.3, §2.7, DECISIONS D49–D55): this
-- device's side of opt-in sync between one person's devices through their
-- own server. Every table here is this device's own and never a record
-- (D19); what does become records, and which columns stay on the device, is
-- the app's registry (`src-tauri/src/device_sync/records/`, docs/SYNC.md).
--
--   * device_sync_device: this device's id (a UUIDv7) and the name it pairs
--     under. Made when sync is first turned on; a profile that never turned
--     it on has no row.
--   * device_sync_config: the one row of sync's state. `off` (every profile
--     starts there) means no trigger, no request and no record: the app
--     behaves as before phase 5 (I1). Every other state keeps the change
--     triggers in place, so a paused device still marks what to push. The
--     server's origin, space and epoch, the server's sync schema at the last
--     round, the cursor (the server `rev` this device has merged up to) and
--     how the last round went. The device token is in the OS credential
--     store only, never here (I10).
--   * device_sync_shadow: per record, the server's state when this device
--     last synced it (a body or a tombstone) and the `rev` that wrote it:
--     the base of a round's three-way merge.
--   * device_sync_dirty: the records this device changed since, written by
--     the change triggers in the transaction that changed them.
--   * device_sync_parked: records received for something not on this device
--     yet (a notice's state before the notice arrives), applied when it
--     does.
--   * device_sync_conflicts: the values this device lost in a merge, for the
--     conflict list and its 내 값으로 되돌리기: a field's value or, when a
--     deletion won, the whole body (`field` NULL). Values are canonical
--     JSON; NULL is a field the body lacked.
CREATE TABLE device_sync_device(
  id INTEGER PRIMARY KEY CHECK(id=1),
  device_id TEXT NOT NULL CHECK(length(device_id)=36),
  name TEXT NOT NULL DEFAULT '' CHECK(length(name)<=100),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE device_sync_config(
  id INTEGER PRIMARY KEY CHECK(id=1),
  state TEXT NOT NULL DEFAULT 'off'
    CHECK(state IN ('off','on','paused','choose','upgrade','revoked','stopped')),
  origin TEXT CHECK(origin IS NULL OR length(origin) BETWEEN 8 AND 512),
  space_id TEXT CHECK(space_id IS NULL OR length(space_id) BETWEEN 1 AND 64),
  epoch TEXT CHECK(epoch IS NULL OR length(epoch) BETWEEN 1 AND 64),
  server_schema INTEGER CHECK(server_schema IS NULL OR server_schema>=1),
  cursor INTEGER NOT NULL DEFAULT 0 CHECK(cursor>=0),
  last_success_at TEXT,
  last_attempt_at TEXT,
  last_error TEXT CHECK(last_error IS NULL OR length(last_error)<=500),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
INSERT INTO device_sync_config(id) VALUES(1);
CREATE TABLE device_sync_shadow(
  type TEXT NOT NULL,
  key TEXT NOT NULL,
  deleted INTEGER NOT NULL CHECK(deleted IN (0,1)),
  body TEXT CHECK((deleted=1)=(body IS NULL)),
  rev INTEGER NOT NULL CHECK(rev>=1),
  PRIMARY KEY(type,key)
) WITHOUT ROWID;
CREATE TABLE device_sync_dirty(
  type TEXT NOT NULL,
  key TEXT NOT NULL,
  PRIMARY KEY(type,key)
) WITHOUT ROWID;
CREATE TABLE device_sync_parked(
  type TEXT NOT NULL,
  key TEXT NOT NULL,
  deleted INTEGER NOT NULL CHECK(deleted IN (0,1)),
  body TEXT CHECK((deleted=1)=(body IS NULL)),
  rev INTEGER NOT NULL CHECK(rev>=1),
  PRIMARY KEY(type,key)
) WITHOUT ROWID;
CREATE TABLE device_sync_conflicts(
  id INTEGER PRIMARY KEY,
  type TEXT NOT NULL,
  key TEXT NOT NULL,
  field TEXT,
  mine TEXT,
  kept TEXT,
  rev INTEGER NOT NULL CHECK(rev>=1),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  reverted_at TEXT
);
CREATE INDEX device_sync_conflicts_record ON device_sync_conflicts(type,key);
CREATE INDEX device_sync_conflicts_created ON device_sync_conflicts(created_at);
PRAGMA user_version=55;
