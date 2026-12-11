CREATE TABLE IF NOT EXISTS cross_chat_envelopes (
                        id TEXT PRIMARY KEY,
                        kind TEXT NOT NULL CHECK(kind IN ('instruction', 'final_result')),
                        source_session_id TEXT NOT NULL,
                        source_run_id TEXT NOT NULL,
                        target_session_id TEXT NOT NULL,
                        action TEXT NOT NULL CHECK(action IN ('instruction', 'final_result')),
                        body TEXT NOT NULL DEFAULT '',
                        source_user_instruction TEXT NOT NULL DEFAULT '',
                        idempotency_key TEXT NOT NULL,
                        authorization_kind TEXT NOT NULL DEFAULT 'explicit_prompt',
                        authorization_route_id TEXT,
                        authorization_pair_id TEXT NOT NULL DEFAULT '',
                        status TEXT NOT NULL,
                        queued_id TEXT,
                        queue_position INTEGER,
                        target_run_id TEXT,
                        result_hash TEXT,
                        error TEXT,
                        lifecycle_status TEXT NOT NULL DEFAULT '',
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        UNIQUE(source_run_id, idempotency_key)
                    );
                    CREATE INDEX IF NOT EXISTS cross_chat_source_run
                        ON cross_chat_envelopes(source_run_id, status);
                    CREATE INDEX IF NOT EXISTS cross_chat_target_status
                        ON cross_chat_envelopes(target_session_id, status);

                    CREATE TABLE IF NOT EXISTS cross_chat_exchanges (
                        id TEXT PRIMARY KEY,
                        requester_session_id TEXT NOT NULL,
                        responder_session_id TEXT NOT NULL,
                        authorization_source_run_id TEXT NOT NULL,
                        authorization_kind TEXT NOT NULL DEFAULT 'explicit_prompt',
                        authorization_route_id TEXT,
                        authorization_pair_id TEXT NOT NULL DEFAULT '',
                        reciprocal_route_effect_id TEXT NOT NULL DEFAULT '',
                        reciprocal_route_actions TEXT NOT NULL DEFAULT '',
                        reciprocal_route_state TEXT NOT NULL DEFAULT '',
                        reciprocal_route_id TEXT NOT NULL DEFAULT '',
                        initial_action TEXT NOT NULL DEFAULT 'request_reply'
                            CHECK(initial_action IN ('instruction', 'request_reply')),
                        source_user_instruction TEXT NOT NULL DEFAULT '',
                        status TEXT NOT NULL CHECK(status IN (
                            'waiting_request', 'active', 'completed',
                            'failed', 'cancelled', 'expired'
                        )),
                        max_legs INTEGER NOT NULL CHECK(max_legs > 0 AND max_legs <= 6),
                        used_legs INTEGER NOT NULL DEFAULT 0
                            CHECK(used_legs >= 0 AND used_legs <= max_legs),
                        active_leg_id TEXT,
                        expires_at TEXT NOT NULL,
                        error_code TEXT,
                        error TEXT,
                        lifecycle_status TEXT NOT NULL DEFAULT '',
                        live_response_requested INTEGER NOT NULL DEFAULT 0
                            CHECK(live_response_requested IN (0, 1)),
                        live_response_lease INTEGER NOT NULL DEFAULT 0
                            CHECK(live_response_lease IN (0, 1)),
                        live_response_instance_id TEXT NOT NULL DEFAULT '',
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        CHECK(requester_session_id <> responder_session_id)
                    );
                    CREATE INDEX IF NOT EXISTS cross_chat_exchange_participants
                        ON cross_chat_exchanges(requester_session_id, responder_session_id, status);
                    CREATE INDEX IF NOT EXISTS cross_chat_exchange_expiry
                        ON cross_chat_exchanges(status, expires_at);

                    CREATE TABLE IF NOT EXISTS cross_chat_exchange_legs (
                        id TEXT PRIMARY KEY,
                        exchange_id TEXT NOT NULL,
                        parent_leg_id TEXT,
                        ordinal INTEGER NOT NULL,
                        source_session_id TEXT NOT NULL,
                        source_run_id TEXT NOT NULL,
                        source_owner_run_id TEXT NOT NULL DEFAULT '',
                        target_session_id TEXT NOT NULL,
                        kind TEXT NOT NULL CHECK(kind IN ('request', 'reply', 'status')),
                        expects_reply INTEGER NOT NULL CHECK(expects_reply IN (0, 1)),
                        response_state TEXT NOT NULL CHECK(response_state IN (
                            'open', 'explicit_committed', 'automatic_committed', 'closed'
                        )),
                        body TEXT NOT NULL,
                        body_chars INTEGER NOT NULL,
                        body_sha256 TEXT NOT NULL,
                        idempotency_key TEXT NOT NULL,
                        status TEXT NOT NULL CHECK(status IN (
                            'registered', 'submitting', 'queued', 'running',
                            'delivered', 'failed', 'cancelled', 'expired'
                        )),
                        queued_id TEXT,
                        queue_position INTEGER,
                        target_run_id TEXT,
                        lifecycle_status TEXT NOT NULL DEFAULT '',
                        error_code TEXT,
                        error TEXT,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        FOREIGN KEY(exchange_id) REFERENCES cross_chat_exchanges(id) ON DELETE CASCADE,
                        UNIQUE(exchange_id, ordinal),
                        UNIQUE(parent_leg_id),
                        UNIQUE(exchange_id, source_run_id),
                        UNIQUE(exchange_id, idempotency_key),
                        CHECK(source_session_id <> target_session_id)
                    );
                    CREATE INDEX IF NOT EXISTS cross_chat_exchange_leg_target_status
                        ON cross_chat_exchange_legs(target_session_id, status);
                    CREATE INDEX IF NOT EXISTS cross_chat_exchange_leg_run
                        ON cross_chat_exchange_legs(target_run_id, status);

                    CREATE TABLE IF NOT EXISTS cross_chat_route_rate_events (
                        effect_id TEXT PRIMARY KEY,
                        source_session_id TEXT NOT NULL,
                        target_session_id TEXT NOT NULL,
                        accepted_at_epoch REAL NOT NULL
                    );
                    CREATE INDEX IF NOT EXISTS cross_chat_route_rate_source_time
                        ON cross_chat_route_rate_events(
                            source_session_id, accepted_at_epoch
                        );
                    CREATE INDEX IF NOT EXISTS cross_chat_route_rate_target_time
                        ON cross_chat_route_rate_events(
                            target_session_id, accepted_at_epoch
                        );
