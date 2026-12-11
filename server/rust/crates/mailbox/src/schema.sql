CREATE TABLE IF NOT EXISTS chat_mailbox_reads (
            id TEXT PRIMARY KEY, target_session_id TEXT NOT NULL,
            source_session_id TEXT NOT NULL, reader_run_id TEXT NOT NULL,
            request_id TEXT NOT NULL, snapshot_seq INTEGER NOT NULL,
            page_limit INTEGER NOT NULL, created_at TEXT NOT NULL,
            UNIQUE(target_session_id, reader_run_id, request_id));

CREATE TABLE IF NOT EXISTS chat_mailbox_messages (
            mailbox_seq INTEGER PRIMARY KEY AUTOINCREMENT,
            message_id TEXT NOT NULL UNIQUE REFERENCES cross_chat_envelopes(id) ON DELETE CASCADE,
            source_session_id TEXT NOT NULL, target_session_id TEXT NOT NULL,
            pair_id TEXT NOT NULL, stored_at TEXT NOT NULL,
            in_reply_to_message_id TEXT, read_id TEXT REFERENCES chat_mailbox_reads(id),
            read_at TEXT, excluded_at TEXT, excluded_reason TEXT,
            read_event_published INTEGER NOT NULL DEFAULT 0 CHECK(read_event_published IN (0,1)));

CREATE TABLE IF NOT EXISTS chat_mailbox_read_pages (
            read_id TEXT NOT NULL REFERENCES chat_mailbox_reads(id) ON DELETE CASCADE,
            after_seq INTEGER NOT NULL, end_seq INTEGER NOT NULL,
            has_more INTEGER NOT NULL CHECK(has_more IN (0,1)), message_ids_json TEXT NOT NULL,
            PRIMARY KEY(read_id, after_seq));

CREATE TABLE IF NOT EXISTS chat_mailbox_wakes (
            target_session_id TEXT PRIMARY KEY,
            last_attempt_seq INTEGER NOT NULL DEFAULT 0 CHECK(last_attempt_seq>=0),
            suppressed_seq INTEGER NOT NULL DEFAULT 0 CHECK(suppressed_seq>=0),
            claim_id TEXT UNIQUE, through_seq INTEGER NOT NULL DEFAULT 0 CHECK(through_seq>=0),
            state TEXT CHECK(state IN ('reserved','admitted')), run_id TEXT,
            updated_at TEXT NOT NULL);

CREATE INDEX IF NOT EXISTS chat_mailbox_sender_order
            ON chat_mailbox_messages(target_session_id, source_session_id, mailbox_seq);

CREATE INDEX IF NOT EXISTS chat_mailbox_unread_order
            ON chat_mailbox_messages(target_session_id, read_at, mailbox_seq);

CREATE INDEX IF NOT EXISTS chat_mailbox_read_outbox
            ON chat_mailbox_messages(read_event_published, mailbox_seq)
            WHERE read_at IS NOT NULL AND excluded_at IS NULL;

CREATE INDEX IF NOT EXISTS chat_mailbox_read_request
            ON chat_mailbox_reads(target_session_id, request_id);
