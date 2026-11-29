-- SPDX-License-Identifier: Apache-2.0
-- Process events: one row per fork, exec or exit.

CREATE TABLE events (
    id             INTEGER PRIMARY KEY,   -- insertion order
    time           INTEGER NOT NULL,      -- nanoseconds since the Unix epoch
    kind           TEXT    NOT NULL CHECK (kind IN ('fork', 'exec', 'exit')),
    pid            INTEGER NOT NULL,
    ppid           INTEGER NOT NULL,
    uid            INTEGER,
    gid            INTEGER,
    name           TEXT    NOT NULL,
    exe            TEXT,
    args           TEXT,                  -- JSON array of strings (exec only)
    args_truncated INTEGER NOT NULL DEFAULT 0,
    exit_code      INTEGER,
    exit_signal    INTEGER,
    started        INTEGER,               -- exit only: when the process started
    kernel_thread  INTEGER NOT NULL DEFAULT 0,
    cgroup_id      INTEGER
) STRICT;

CREATE INDEX events_time ON events (time, id);
CREATE INDEX events_pid_time ON events (pid, time);
