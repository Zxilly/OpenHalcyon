CREATE TABLE IF NOT EXISTS chat_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    room_jid TEXT NULL,
    sender TEXT NOT NULL,
    recipient TEXT NULL,
    stanza_type TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at_ms BIGINT NOT NULL,
    delivered INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS chat_messages_room_idx ON chat_messages(room_jid, id);
CREATE INDEX IF NOT EXISTS chat_messages_offline_idx ON chat_messages(recipient, delivered, id);

CREATE TABLE IF NOT EXISTS group_progression (
    group_id TEXT PRIMARY KEY REFERENCES community_groups(id) ON DELETE CASCADE,
    fame BIGINT NOT NULL DEFAULT 0,
    xp BIGINT NOT NULL DEFAULT 0,
    level INTEGER NOT NULL DEFAULT 1,
    season_chest_level INTEGER NOT NULL DEFAULT 1,
    tier INTEGER NOT NULL DEFAULT 0,
    region TEXT NOT NULL DEFAULT 'na',
    language_code TEXT NOT NULL DEFAULT 'EN',
    guild_type TEXT NOT NULL DEFAULT 'GUILD_TYPE_ANY',
    minimum_skill_tier INTEGER NOT NULL DEFAULT -2,
    updated_at_ms BIGINT NOT NULL DEFAULT 0
);
