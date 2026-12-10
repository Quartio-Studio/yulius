-- Yulius migration 0096 (SPEC-708, ADR-0490): a person's Superagent chats. Each chat is a Global
-- Superagent session in its own folder (`folder`, under `users/<id>/superagent`), so its Claude
-- Code conversations are its own; `origin_sandbox` names the sandbox whose Superagent
-- conversation it was brought over from. `superagent_chat_imports` marks what was brought over
-- (`global`, `sandbox:<id>`), once per person and source.
CREATE TABLE superagent_chats (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0,
    folder TEXT NOT NULL,
    origin_sandbox TEXT,
    created_at INTEGER NOT NULL,
    opened_at INTEGER NOT NULL,
    archived_at INTEGER,
    UNIQUE (user_id, folder)
);

CREATE INDEX superagent_chats_by_user ON superagent_chats (user_id, archived_at);

CREATE TABLE superagent_chat_imports (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    imported_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, source)
);
