CREATE TABLE IF NOT EXISTS threads (
            id TEXT PRIMARY KEY, owner TEXT, agent TEXT, project TEXT,
            cwd TEXT, writable INTEGER, session TEXT);
CREATE TABLE IF NOT EXISTS metrics (stamp REAL, name TEXT, value REAL);
        CREATE INDEX IF NOT EXISTS metrics_stamp ON metrics(stamp);
        CREATE TABLE IF NOT EXISTS prefs (
            tid TEXT PRIMARY KEY, model TEXT, effort TEXT, persona TEXT DEFAULT 'default',
            notify INTEGER DEFAULT 0, strategy TEXT DEFAULT 'solo');
        CREATE TABLE IF NOT EXISTS thread_keepalive (
            tid TEXT PRIMARY KEY, enabled INTEGER DEFAULT 1, next_due INTEGER DEFAULT 0);
        CREATE TABLE IF NOT EXISTS power_preferences (
            owner TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS codex_defaults (
            owner TEXT, guild TEXT, channel TEXT, mode TEXT NOT NULL,
            PRIMARY KEY(owner, guild, channel));
        CREATE TABLE IF NOT EXISTS codex_network (
            owner TEXT, guild TEXT, channel TEXT, PRIMARY KEY(owner, guild, channel));
        CREATE TABLE IF NOT EXISTS windows_access (
            owner TEXT, guild TEXT, channel TEXT, tid TEXT, enabled INTEGER NOT NULL,
            PRIMARY KEY(owner, guild, channel, tid));
        CREATE TABLE IF NOT EXISTS codex_full_host (
            owner TEXT, guild TEXT, channel TEXT, tid TEXT, enabled INTEGER NOT NULL,
            PRIMARY KEY(owner, guild, channel, tid));
        CREATE TABLE IF NOT EXISTS codex_modes (
            tid TEXT PRIMARY KEY, mode TEXT NOT NULL, explicit INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS read_only_threads (tid TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS interactive_threads (
            tid TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS peers (
            tid TEXT PRIMARY KEY, session TEXT UNIQUE);
        CREATE TABLE IF NOT EXISTS undelivered (
            id INTEGER PRIMARY KEY AUTOINCREMENT, tid TEXT UNIQUE, heading TEXT, answer TEXT);
        CREATE TABLE IF NOT EXISTS activity (
            tid TEXT PRIMARY KEY, state TEXT, updated INTEGER);
        CREATE TABLE IF NOT EXISTS events (
            tid TEXT, outcome TEXT, stamp INTEGER);
        CREATE TABLE IF NOT EXISTS schedules (
            tid TEXT PRIMARY KEY, prompt TEXT, due INTEGER, period INTEGER, remaining INTEGER);
        CREATE TABLE IF NOT EXISTS usage_reports (
            owner TEXT, guild TEXT, channel TEXT, enabled INTEGER, next_due INTEGER,
            unavailable INTEGER DEFAULT 0, PRIMARY KEY(owner,guild,channel));
        CREATE TABLE IF NOT EXISTS api_grants (
            owner TEXT, guild TEXT, channel TEXT, cents INTEGER, recorded INTEGER,
            renews TEXT, PRIMARY KEY(owner,guild,channel));
        CREATE TABLE IF NOT EXISTS digest (
            owner TEXT PRIMARY KEY, hour INTEGER, last_day INTEGER);
PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS backlog (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            tid TEXT NOT NULL, guild TEXT NOT NULL, channel TEXT NOT NULL,
            interactive INTEGER NOT NULL, prompt TEXT NOT NULL,
            image BLOB, extension TEXT);
        CREATE TABLE IF NOT EXISTS staged_files (
            tid TEXT, mid INTEGER, position INTEGER, filename TEXT, data BLOB,
            PRIMARY KEY(tid,mid,position));
        CREATE TABLE IF NOT EXISTS inbox_activation (
            owner TEXT PRIMARY KEY, guild TEXT, channel TEXT, release TEXT);
        CREATE TABLE IF NOT EXISTS discord_cursor (
            tid TEXT PRIMARY KEY, guild TEXT, channel TEXT, last_id INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS discord_receipts (
            tid TEXT, mid INTEGER, PRIMARY KEY(tid,mid));
        CREATE INDEX IF NOT EXISTS backlog_thread ON backlog(tid,seq);
