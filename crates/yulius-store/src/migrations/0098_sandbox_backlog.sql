-- A sandbox's Backlog (SPEC-703 BKL-001..006): things to do written down without starting a task,
-- shared by the people who can see the sandbox. Items are only added and removed; at most 200 per
-- sandbox (checked by the store in the statement that inserts).
CREATE TABLE backlog_items (
    id         TEXT PRIMARY KEY,
    sandbox_id TEXT NOT NULL REFERENCES sandboxes(id) ON DELETE CASCADE,
    text       TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX backlog_items_sandbox ON backlog_items (sandbox_id, created_at);
