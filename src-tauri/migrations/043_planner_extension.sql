-- The planner (DECISIONS D15, D17). Its tables are the planner core's, created
-- by its own migrations (`schema_migration`) before this one runs, together
-- with the owner row and the Inbox (`storage::planner`). The data layer is
-- always there; the extension only shows the planner's screens, so it starts
-- off on every profile.
INSERT INTO extension_preferences(extension_id,enabled) VALUES('planner',0)
ON CONFLICT(extension_id) DO NOTHING;
PRAGMA user_version=43;
