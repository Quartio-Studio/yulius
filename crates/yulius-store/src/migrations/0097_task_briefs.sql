-- Yulius migration 0097 (SPEC-709 ENG-001, ADR-0491): a task's English brief, written by the task
-- namer from its request in any language. The request itself stays in `tasks.prompt`. At most one
-- brief per task, removed with the task (schema version 96).
CREATE TABLE task_briefs (
    task_id TEXT PRIMARY KEY REFERENCES tasks(id),
    brief TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
