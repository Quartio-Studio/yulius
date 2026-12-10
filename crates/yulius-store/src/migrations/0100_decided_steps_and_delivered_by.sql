-- Yulius migration 0100 (SPEC-702 FB-001, FB-002): a blocked step a person decided to leave
-- undone, which stays visible but asks nobody again; and the merged pull request of another task
-- that delivered a task's result, verified when recorded (schema version 99).
ALTER TABLE steps ADD COLUMN decided INTEGER NOT NULL DEFAULT 0;
CREATE TABLE task_delivered_by (
    task_id TEXT PRIMARY KEY REFERENCES tasks(id),
    pr_number INTEGER NOT NULL,
    merged_sha TEXT,
    recorded_at INTEGER NOT NULL
);
