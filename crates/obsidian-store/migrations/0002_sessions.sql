-- SPDX-License-Identifier: Apache-2.0
-- Browser sessions. Only a hash of each session token is stored, so reading
-- the database doesn't give access to the web interface.

CREATE TABLE sessions (
    token_hash TEXT    PRIMARY KEY,  -- SHA-256 of the session token, hex
    created    INTEGER NOT NULL,     -- milliseconds since the Unix epoch
    last_used  INTEGER NOT NULL,
    user_agent TEXT
) STRICT;
