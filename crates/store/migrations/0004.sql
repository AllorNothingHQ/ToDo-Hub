-- For lines that are equal: a keyed fingerprint of the task lines around this one.
ALTER TABLE vault_tasks ADD COLUMN near TEXT NOT NULL DEFAULT '';
