//! The database's schema: every migration in order, the numbers of the
//! ones that need more than their SQL, and the tables made apart.

/// Migrations in order. Never edit one: add a new one instead.
pub(super) const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE account (
        id          INTEGER PRIMARY KEY,
        name        TEXT NOT NULL,
        email       TEXT NOT NULL UNIQUE,
        color       TEXT NOT NULL,
        kind        TEXT NOT NULL,
        imap_host   TEXT,
        imap_port   INTEGER,
        smtp_host   TEXT,
        smtp_port   INTEGER,
        jmap_url    TEXT
    );
    CREATE TABLE message (
        account     INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox     TEXT NOT NULL,
        uid         INTEGER NOT NULL,
        from_name   TEXT NOT NULL,
        from_email  TEXT NOT NULL,
        subject     TEXT NOT NULL,
        preview     TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        flags       INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE INDEX message_by_date ON message(mailbox, received_at DESC);
"#,
    r#"
    CREATE TABLE mailbox (
        account        INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        name           TEXT NOT NULL,
        uid_validity   INTEGER NOT NULL,
        highest_modseq INTEGER,
        PRIMARY KEY (account, name)
    );
    CREATE TABLE message_body (
        account     INTEGER NOT NULL,
        mailbox     TEXT NOT NULL,
        uid         INTEGER NOT NULL,
        text        TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
"#,
    r#"
    -- Covers the whole ORDER BY of the unified inbox, so paging needs no sort.
    DROP INDEX message_by_date;
    CREATE INDEX message_by_date ON message(mailbox, received_at DESC, account, uid DESC);
"#,
    r#"
    ALTER TABLE account ADD COLUMN imap_security TEXT;
    ALTER TABLE account ADD COLUMN smtp_security TEXT;
    ALTER TABLE account ADD COLUMN username TEXT;
"#,
    r#"
    ALTER TABLE account ADD COLUMN sender_name TEXT NOT NULL DEFAULT '';
"#,
    r#"
    -- Headers for replies, and rows hidden while an action can be undone.
    ALTER TABLE message ADD COLUMN message_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN refs TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN reply_to TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;
    DROP INDEX message_by_date;
    CREATE INDEX message_by_date ON message(mailbox, hidden, received_at DESC, account, uid DESC);
"#,
    r#"
    -- Full-text search. One row per message, keyed by the message's rowid
    -- and kept in step by triggers. VACUUM can renumber rowids: run
    -- Store::rebuild_search_index after one.
    CREATE VIRTUAL TABLE message_fts USING fts5(
        subject, sender, preview, body,
        tokenize = 'unicode61 remove_diacritics 2',
        prefix = '2 3'
    );
    CREATE TRIGGER message_fts_insert AFTER INSERT ON message BEGIN
        INSERT INTO message_fts (rowid, subject, sender, preview, body)
        VALUES (new.rowid, new.subject, new.from_name || ' ' || new.from_email, new.preview,
                COALESCE((SELECT text FROM message_body
                          WHERE account = new.account AND mailbox = new.mailbox AND uid = new.uid), ''));
    END;
    CREATE TRIGGER message_fts_delete AFTER DELETE ON message BEGIN
        DELETE FROM message_fts WHERE rowid = old.rowid;
    END;
    CREATE TRIGGER message_fts_update AFTER UPDATE OF subject, from_name, from_email, preview ON message BEGIN
        UPDATE message_fts
        SET subject = new.subject, sender = new.from_name || ' ' || new.from_email, preview = new.preview
        WHERE rowid = new.rowid;
    END;
    CREATE TRIGGER message_fts_body AFTER INSERT ON message_body BEGIN
        UPDATE message_fts SET body = new.text
        WHERE rowid = (SELECT rowid FROM message
                       WHERE account = new.account AND mailbox = new.mailbox AND uid = new.uid);
    END;
    INSERT INTO message_fts (rowid, subject, sender, preview, body)
    SELECT m.rowid, m.subject, m.from_name || ' ' || m.from_email, m.preview, COALESCE(b.text, '')
    FROM message m LEFT JOIN message_body b USING (account, mailbox, uid);
"#,
    r#"
    -- Reading HTML safely. format: 0 = cached before HTML was kept (fetch
    -- again), 1 = plain text only, 2 = has HTML.
    ALTER TABLE message_body ADD COLUMN html TEXT;
    ALTER TABLE message_body ADD COLUMN format INTEGER NOT NULL DEFAULT 0;
    -- Senders whose remote images always load.
    CREATE TABLE trusted_sender (
        email    TEXT PRIMARY KEY COLLATE NOCASE,
        added_at INTEGER NOT NULL
    );
    CREATE TABLE setting (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    -- What was stopped in each message, the first time it was read. Kept
    -- when the message goes, so the 30-day totals stay true.
    CREATE TABLE privacy_log (
        account  INTEGER NOT NULL,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        read_at  INTEGER NOT NULL,
        trackers INTEGER NOT NULL,
        links    INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
"#,
    r#"
    -- The parts of what was stopped, for the 30-day totals.
    ALTER TABLE privacy_log ADD COLUMN pixels INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE privacy_log ADD COLUMN suspicious INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- Files attached to a message: what they are, not their content, which
    -- is fetched from the server when the person opens one.
    CREATE TABLE attachment (
        account  INTEGER NOT NULL,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        part     INTEGER NOT NULL,
        name     TEXT NOT NULL,
        mime     TEXT NOT NULL,
        size     INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid, part),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    -- Bodies cached before attachments were listed: fetch them again.
    UPDATE message_body SET format = 0;
"#,
    r#"
    -- Which server folder of each account has which job, and the job of
    -- each message's folder, so a unified list reads one index.
    CREATE TABLE folder_role (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        role    TEXT NOT NULL,
        mailbox TEXT NOT NULL,
        PRIMARY KEY (account, role)
    );
    ALTER TABLE message ADD COLUMN folder TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN to_list TEXT NOT NULL DEFAULT '';
    UPDATE message SET folder = 'inbox' WHERE mailbox = 'INBOX';
    CREATE INDEX message_by_folder ON message(folder, received_at DESC, account, uid DESC);
"#,
    r#"
    -- Conversations: every message carries the Message-ID of the first
    -- message of its thread (the first References entry), so a thread is
    -- one index lookup, across folders.
    ALTER TABLE message ADD COLUMN thread TEXT NOT NULL DEFAULT '';
    UPDATE message SET thread = CASE
        WHEN refs <> '' THEN substr(refs, 1, instr(refs || ' ', ' ') - 1)
        WHEN message_id <> '' THEN message_id
        ELSE account || '/' || mailbox || '/' || uid END;
    CREATE INDEX message_by_id ON message(account, message_id);
    CREATE INDEX message_by_thread ON message(account, thread, folder, received_at DESC);
    -- A reply that only had In-Reply-To joins its parent's thread.
    UPDATE message SET thread = (
        SELECT p.thread FROM message p
        WHERE p.account = message.account AND p.message_id = message.thread
          AND p.thread <> message.thread LIMIT 1)
    WHERE EXISTS (
        SELECT 1 FROM message p
        WHERE p.account = message.account AND p.message_id = message.thread
          AND p.thread <> message.thread);
"#,
    r#"
    -- Signatures, each belonging to one account. At most one per account is
    -- for new emails and one for replies and forwards.
    CREATE TABLE signature (
        id          INTEGER PRIMARY KEY,
        account     INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        label       TEXT NOT NULL,
        template    TEXT NOT NULL,
        name        TEXT NOT NULL DEFAULT '',
        role        TEXT NOT NULL DEFAULT '',
        company     TEXT NOT NULL DEFAULT '',
        phone       TEXT NOT NULL DEFAULT '',
        website     TEXT NOT NULL DEFAULT '',
        accent      TEXT NOT NULL DEFAULT 'blue',
        logo_mime   TEXT,
        logo        BLOB,
        for_new     INTEGER NOT NULL DEFAULT 0,
        for_replies INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX signature_by_account ON signature(account);
"#,
    r#"
    -- JMAP names messages with strings, not numbers: each one gets a local
    -- number per folder, never reused, so the rest of the cache is the same
    -- for every kind of account.
    CREATE TABLE jmap_email (
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        email_id TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid),
        UNIQUE (account, mailbox, email_id)
    );
    CREATE TABLE jmap_mailbox (
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox  TEXT NOT NULL,
        next_uid INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox)
    );
"#,
    r#"
    -- Changes made while the server could not be reached, sent when the
    -- connection is back.
    CREATE TABLE pending_change (
        id       INTEGER PRIMARY KEY,
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        change   TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX pending_by_account ON pending_change(account, id);
"#,
    r#"
    -- Each account's own folders, in the server's tree order, and where a
    -- move while offline goes.
    CREATE TABLE account_folder (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox    TEXT NOT NULL,
        name       TEXT NOT NULL,
        depth      INTEGER NOT NULL,
        position   INTEGER NOT NULL,
        selectable INTEGER NOT NULL,
        unread     INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, mailbox)
    );
    ALTER TABLE pending_change ADD COLUMN target TEXT NOT NULL DEFAULT '';
"#,
    r#"
    -- Mail sent while offline: what was written, to reopen it, and the
    -- message as built, to send it as it was.
    CREATE TABLE outbox (
        id          INTEGER PRIMARY KEY,
        account     INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        from_name   TEXT NOT NULL,
        from_email  TEXT NOT NULL,
        to_list     TEXT NOT NULL,
        cc_list     TEXT NOT NULL,
        bcc_list    TEXT NOT NULL,
        subject     TEXT NOT NULL,
        body        TEXT NOT NULL,
        in_reply_to TEXT,
        refs        TEXT NOT NULL,
        signature   INTEGER,
        message_id  TEXT NOT NULL,
        mail_from   TEXT NOT NULL,
        recipients  TEXT NOT NULL,
        raw         BLOB NOT NULL,
        saved_mailbox TEXT,
        saved_uid   INTEGER,
        queued_at   INTEGER NOT NULL,
        error       TEXT
    );
    CREATE TABLE outbox_file (
        outbox   INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        name     TEXT NOT NULL,
        mime     TEXT NOT NULL,
        data     BLOB NOT NULL,
        PRIMARY KEY (outbox, position)
    );
"#,
    r#"
    -- Newsletters: what the list headers said, and whether they were read
    -- (mail cached before this had them left out). `words` is known once
    -- the body is, for the reading time.
    ALTER TABLE message ADD COLUMN newsletter INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE message ADD COLUMN unsubscribe TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN one_click INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE message ADD COLUMN list_checked INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE message ADD COLUMN words INTEGER NOT NULL DEFAULT 0;
    -- Senders whose inbox mail the person moved: 'inbox' or 'newsletters'.
    CREATE TABLE sender_zone (
        email TEXT PRIMARY KEY,
        zone  TEXT NOT NULL
    );
"#,
    r#"
    -- The Vault: the card a receipt, bill, parcel or booking makes, as
    -- JSON. `vault_checked`: the message was looked at (mail cached
    -- before this is looked at a round at a time).
    ALTER TABLE message ADD COLUMN vault_checked INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE vault_card (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        key     TEXT NOT NULL,
        data    TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE TRIGGER vault_card_gone AFTER DELETE ON message BEGIN
        DELETE FROM vault_card
        WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
    -- Bills the person marked paid, by card key, which outlives a move.
    CREATE TABLE vault_paid (
        key     TEXT PRIMARY KEY,
        paid_at INTEGER NOT NULL
    );
"#,
    r#"
    -- Files listed from the server's outline of a message (BODYSTRUCTURE),
    -- before its body is here: `section` is the part's number there and
    -- `encoding` how it travels, so it can be fetched alone.
    -- `files_checked`: the message's files are listed.
    ALTER TABLE attachment ADD COLUMN section TEXT;
    ALTER TABLE attachment ADD COLUMN encoding TEXT;
    ALTER TABLE message ADD COLUMN files_checked INTEGER NOT NULL DEFAULT 0;
    UPDATE message SET files_checked = 1 WHERE EXISTS (
        SELECT 1 FROM message_body b WHERE b.account = message.account
            AND b.mailbox = message.mailbox AND b.uid = message.uid AND b.format > 0);
    -- Small previews of attached pictures, by file name, which outlives
    -- the part numbers changing once the body is here.
    CREATE TABLE attachment_thumb (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        name    TEXT NOT NULL,
        data    BLOB NOT NULL,
        PRIMARY KEY (account, mailbox, uid, name),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
"#,
    r#"
    -- Snoozed mail: when it comes back, as the server's keyword says
    -- (`snooze_until`), and as this device asked, by Message-ID, for
    -- servers that keep no keywords and for JMAP.
    ALTER TABLE message ADD COLUMN snooze_until INTEGER;
    CREATE TABLE snooze (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        until      INTEGER NOT NULL,
        PRIMARY KEY (account, message_id)
    );
"#,
    r#"
    -- Mail sent later: when it goes.
    ALTER TABLE outbox ADD COLUMN send_at INTEGER;
"#,
    r#"
    -- Senders whose new mail makes no notification.
    CREATE TABLE muted_sender (
        email TEXT PRIMARY KEY COLLATE NOCASE
    );
"#,
    r#"
    -- Rules that sorted new inbox mail on this device. No longer used: the
    -- table stays, with what older versions put in it.
    CREATE TABLE rule (
        id INTEGER PRIMARY KEY,
        account INTEGER REFERENCES account(id) ON DELETE CASCADE,
        field TEXT NOT NULL,
        op TEXT NOT NULL,
        value TEXT NOT NULL,
        action TEXT NOT NULL,
        target TEXT NOT NULL DEFAULT '',
        enabled INTEGER NOT NULL DEFAULT 1,
        created_at INTEGER NOT NULL,
        last_run INTEGER,
        matched INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- Invites: the calendar part a message carries, and how they were
    -- answered here. Bodies of the last 60 days are fetched again, so the
    -- invites among them show.
    ALTER TABLE message_body ADD COLUMN calendar TEXT;
    UPDATE message_body SET format = 0 WHERE EXISTS (
        SELECT 1 FROM message m WHERE m.account = message_body.account
            AND m.mailbox = message_body.mailbox AND m.uid = message_body.uid
            AND m.received_at > CAST(strftime('%s', 'now') AS INTEGER) - 60 * 86400);
    CREATE TABLE invite_answer (
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        event    TEXT NOT NULL,
        answer   TEXT NOT NULL,
        sequence INTEGER NOT NULL,
        at       INTEGER NOT NULL,
        PRIMARY KEY (account, event)
    );
"#,
    r#"
    -- Calendars connected in Settings: where they are, which calendars
    -- they hold, and their events for the weeks ahead, to tell when you
    -- are busy. Passwords are in the system keychain.
    CREATE TABLE calendar_source (
        id       INTEGER PRIMARY KEY,
        kind     TEXT NOT NULL,
        name     TEXT NOT NULL,
        url      TEXT NOT NULL,
        username TEXT NOT NULL DEFAULT '',
        account  INTEGER REFERENCES account(id) ON DELETE SET NULL,
        synced   INTEGER
    );
    CREATE TABLE calendar (
        id           INTEGER PRIMARY KEY,
        source       INTEGER NOT NULL REFERENCES calendar_source(id) ON DELETE CASCADE,
        url          TEXT NOT NULL,
        name         TEXT NOT NULL,
        color        TEXT,
        read_only    INTEGER NOT NULL DEFAULT 0,
        availability INTEGER NOT NULL DEFAULT 1,
        UNIQUE (source, url)
    );
    CREATE TABLE calendar_event (
        calendar INTEGER NOT NULL REFERENCES calendar(id) ON DELETE CASCADE,
        uid      TEXT NOT NULL,
        start    INTEGER NOT NULL,
        end      INTEGER NOT NULL,
        all_day  INTEGER NOT NULL,
        floating INTEGER NOT NULL,
        summary  TEXT NOT NULL
    );
    CREATE INDEX calendar_event_start ON calendar_event (start);
"#,
    r#"
    -- Days found in a message's words and put in a calendar, by event uid.
    CREATE TABLE found_date (
        uid      TEXT PRIMARY KEY,
        calendar TEXT NOT NULL,
        added    INTEGER NOT NULL
    );
"#,
    r#"
    -- Vault notices already given: one of each kind per card.
    CREATE TABLE vault_notice (
        key  TEXT NOT NULL,
        tag  TEXT NOT NULL,
        at   INTEGER NOT NULL,
        PRIMARY KEY (key, tag)
    );
"#,
    r#"
    -- "If nobody replies": a snoozed message also comes back as soon as
    -- someone else writes in its thread after this time.
    ALTER TABLE snooze ADD COLUMN unless_reply INTEGER;
"#,
    r#"
    -- Senders whose new mail goes straight to Trash.
    CREATE TABLE blocked_sender (
        email TEXT PRIMARY KEY COLLATE NOCASE
    );
"#,
    r#"
    -- Pictures inside messages (`cid:`), kept with their body. Bodies
    -- cached before, that show some, are fetched again.
    CREATE TABLE inline_image (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        cid     TEXT NOT NULL,
        mime    TEXT NOT NULL,
        data    BLOB NOT NULL,
        PRIMARY KEY (account, mailbox, uid, cid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    UPDATE message_body SET format = 0 WHERE html LIKE '%cid:%';
"#,
    r#"
    -- Certified-mail (PEC) receipts, kept out of the inbox and gathered on
    -- the message they are about. Receipts cached before are fetched again.
    CREATE TABLE pec_receipt (
        account    INTEGER NOT NULL,
        mailbox    TEXT NOT NULL,
        uid        INTEGER NOT NULL,
        kind       TEXT NOT NULL,
        refers     TEXT NOT NULL,
        recipients TEXT NOT NULL,
        reason     TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    CREATE INDEX pec_receipt_refers ON pec_receipt (account, refers);
    DELETE FROM message
     WHERE mailbox = 'INBOX' AND lower(from_email) LIKE 'posta-certificata@%'
       AND (upper(subject) LIKE 'ACCETTAZIONE:%' OR upper(subject) LIKE 'CONSEGNA:%'
            OR upper(subject) LIKE 'PRESA IN CARICO:%' OR upper(subject) LIKE 'AVVISO DI %');
"#,
    r#"
    -- Drafts saved while the server could not be reached: the message as
    -- built, and the copy on the server it replaces, uploaded once the
    -- connection is back.
    CREATE TABLE draft_waiting (
        id              INTEGER PRIMARY KEY,
        account         INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        raw             BLOB NOT NULL,
        message_id      TEXT NOT NULL,
        earlier_account INTEGER,
        earlier_mailbox TEXT,
        earlier_uid     INTEGER,
        signature       TEXT,
        saved_at        INTEGER NOT NULL
    );
"#,
    r#"
    -- Templates the "/" of compose puts in a message: on this device, for
    -- every account. `used_at` lists the ones used last first.
    CREATE TABLE message_template (
        id      INTEGER PRIMARY KEY,
        name    TEXT NOT NULL,
        subject TEXT NOT NULL DEFAULT '',
        body    TEXT NOT NULL DEFAULT '',
        used_at INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- The account's server vouched for the domain in From (DKIM, SPF,
    -- DMARC). Bodies kept before stay unmarked.
    ALTER TABLE message_body ADD COLUMN verified INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- How many emails a folder holds on the server, for Rules & folders.
    ALTER TABLE account_folder ADD COLUMN total INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- Every address a message went to, lowercase and space separated, so
    -- replies go from the one written to. Inbox mail kept before has its
    -- headers read again, with the list headers.
    ALTER TABLE message ADD COLUMN recipients TEXT NOT NULL DEFAULT '';
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
    -- Other addresses an account sends from.
    CREATE TABLE account_alias (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email   TEXT NOT NULL COLLATE NOCASE,
        PRIMARY KEY (account, email)
    );
    -- Groups of addresses from different accounts and domains. An address
    -- is in one group at most.
    CREATE TABLE address_group (
        id             INTEGER PRIMARY KEY,
        name           TEXT NOT NULL,
        color          TEXT NOT NULL,
        signature      INTEGER REFERENCES signature(id) ON DELETE SET NULL,
        send_from      TEXT NOT NULL DEFAULT '',
        separate_inbox INTEGER NOT NULL DEFAULT 1,
        notify         INTEGER NOT NULL DEFAULT 1,
        position       INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE group_address (
        grp      INTEGER NOT NULL REFERENCES address_group(id) ON DELETE CASCADE,
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email    TEXT NOT NULL COLLATE NOCASE UNIQUE,
        position INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- Previews made before style sheets, invisible padding and the
    -- parser's "..." were left out: Store::clean_previews redoes them.
"#,
    r#"
    -- Who the person moved to which folder, for the rule Rules & folders
    -- suggests. Kept for 60 days.
    CREATE TABLE IF NOT EXISTS move_log (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        sender  TEXT NOT NULL COLLATE NOCASE,
        name    TEXT NOT NULL DEFAULT '',
        target  TEXT NOT NULL,
        at      INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS move_log_at ON move_log (at);
"#,
    r#"
    -- Sent mail the person stopped waiting on: Waiting leaves it out.
    CREATE TABLE IF NOT EXISTS waiting_done (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        PRIMARY KEY (account, message_id)
    );
"#,
    r#"
    -- The order the person dragged an account's folders into, among their
    -- siblings; folders without one keep the server's order, after them.
    CREATE TABLE IF NOT EXISTS folder_order (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox TEXT NOT NULL,
        rank    INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox)
    );
"#,
    r#"
    -- How often an .ics feed asks to be read again, as it says itself.
    -- Each device reads its feeds, so this stays out of the sync space.
    CREATE TABLE IF NOT EXISTS calendar_refresh (
        source INTEGER PRIMARY KEY REFERENCES calendar_source(id) ON DELETE CASCADE,
        every  INTEGER NOT NULL
    );
"#,
    r#"
    -- Labels (`LabelsToApprove`): colored words shared across accounts,
    -- kept on the server as keywords.
    CREATE TABLE IF NOT EXISTS label (
        id      INTEGER PRIMARY KEY,
        name    TEXT NOT NULL UNIQUE COLLATE NOCASE,
        color   TEXT NOT NULL,
        keyword TEXT NOT NULL UNIQUE,
        rank    INTEGER NOT NULL DEFAULT 0
    );
    -- A message's label keywords, lower case, space separated; gone with
    -- the message.
    CREATE TABLE IF NOT EXISTS message_labels (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        labels  TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE TRIGGER IF NOT EXISTS message_labels_gone AFTER DELETE ON message
    BEGIN
        DELETE FROM message_labels
         WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
"#,
    r#"
    -- The Vault reads its mail again: refunds are no bills any more, and
    -- reminders about one bill share a card.
    UPDATE message SET vault_checked = 0;
"#,
    r#"
    -- Sender pictures (`PicturesToApprove`): a company's verified logo or
    -- website icon, per mail domain, as a square PNG; kind 'none' when
    -- there was nothing, so it isn't asked again too soon.
    CREATE TABLE IF NOT EXISTS sender_picture (
        domain     TEXT PRIMARY KEY,
        kind       TEXT NOT NULL,
        png        BLOB NOT NULL,
        fetched_at INTEGER NOT NULL
    );
"#,
    r#"
    -- Previews made before they followed the reader: they ran blocks
    -- together or kept raw HTML. Mail listed from now on is right at once.
    CREATE TABLE IF NOT EXISTS preview_stale (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    INSERT OR IGNORE INTO preview_stale (account, mailbox, uid)
        SELECT account, mailbox, uid FROM message;
    CREATE TRIGGER IF NOT EXISTS preview_stale_gone AFTER DELETE ON message
    BEGIN
        DELETE FROM preview_stale
         WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
"#,
    r#"
    -- Mail a rule moved to the Vault, by its Message-ID, which it keeps
    -- in the folder it lands in: it always makes a card.
    CREATE TABLE IF NOT EXISTS vault_pin (
        message_id TEXT PRIMARY KEY,
        pinned_at  INTEGER NOT NULL
    );
"#,
    r#"
    -- Previews made from a text part that carried the pictures'
    -- descriptions ("Focusrite Logo"): made again from the HTML.
    INSERT OR IGNORE INTO preview_stale (account, mailbox, uid)
        SELECT account, mailbox, uid FROM message;
"#,
    r#"
    -- The Vault reads its mail again: a payment that went through
    -- ("Payment Successful", "payment to …") is no bill to pay.
    UPDATE message SET vault_checked = 0;
"#,
    r#"
    -- Previews that kept written-out links or lines of one sign.
    INSERT OR IGNORE INTO preview_stale (account, mailbox, uid)
        SELECT account, mailbox, uid FROM message
         WHERE preview LIKE '%http%' OR preview LIKE '%www.%'
            OR preview LIKE '%===%' OR preview LIKE '%---%' OR preview LIKE '%***%';
"#,
    r#"
    -- "Remind me if nobody replies": sent mail, by Message-ID, that comes
    -- back to the top of the inbox at `at` while it waits for a reply.
    -- `noticed`: its notification was given. Kept on this device.
    CREATE TABLE IF NOT EXISTS reply_reminder (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        at         INTEGER NOT NULL,
        noticed    INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, message_id)
    );
"#,
    r#"
    -- The away message (`RemindAwayPrintToApprove`): what the person set
    -- per account, as days from 1970-01-01 in the zone `zone` minutes east
    -- of UTC. The reply itself lives on the mail server; `placed` says it
    -- is there now, `device_dates` that the server can't tell dates and
    -- this device starts and ends it. Kept on this device.
    CREATE TABLE IF NOT EXISTS away_message (
        account      INTEGER PRIMARY KEY REFERENCES account(id) ON DELETE CASCADE,
        enabled      INTEGER NOT NULL DEFAULT 0,
        start_day    INTEGER,
        end_day      INTEGER,
        subject      TEXT NOT NULL DEFAULT '',
        body         TEXT NOT NULL DEFAULT '',
        zone         INTEGER NOT NULL DEFAULT 0,
        placed       INTEGER NOT NULL DEFAULT 0,
        device_dates INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- The Vault reads its mail again, a year of it: failed charges with
    -- no sum, a train's coach and seat, the post's "la spedizione … è
    -- stata consegnata", and its new kinds (sales, stays, parking,
    -- ferries, car hire, events, deadlines, gift cards, documents).
    UPDATE message SET vault_checked = 0;
"#,
    r#"
    -- Who the person wrote to, from their Sent mail: those senders are
    -- people even through a list or from info@ (`FiltersToApprove`).
    CREATE TABLE IF NOT EXISTS written_to (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email   TEXT NOT NULL,
        PRIMARY KEY (account, email)
    );
    CREATE INDEX IF NOT EXISTS written_to_email ON written_to (email);
    -- Senders the person moved by hand: 1 People, 0 Notifications.
    CREATE TABLE IF NOT EXISTS sender_side (
        email  TEXT PRIMARY KEY,
        people INTEGER NOT NULL
    );
"#,
    r#"
    -- Inbox mail kept before has its headers read again, for `bulk`
    -- (added by `Store::migrate`, so that this runs again safely).
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
"#,
    r#"
    -- And once more, for the marks mailing services leave (Feedback-ID…).
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
"#,
    r#"
    -- What the account's server found about the sender of a kept body,
    -- for the warning band of `ProtectionToApprove`: the domain in From
    -- failed its DMARC check, whose signature passed, and the server that
    -- sent it. Bodies kept before have none.
    CREATE TABLE IF NOT EXISTS sender_check (
        account      INTEGER NOT NULL,
        mailbox      TEXT NOT NULL,
        uid          INTEGER NOT NULL,
        dmarc_failed INTEGER NOT NULL DEFAULT 0,
        signed_by    TEXT NOT NULL DEFAULT '',
        sent_by      TEXT NOT NULL DEFAULT '',
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
"#,
    r#"
    -- Re-read existing Vault cards to include the merchant's VAT number.
    UPDATE message SET vault_checked = 0
     WHERE EXISTS (SELECT 1 FROM vault_card c
        WHERE c.account = message.account AND c.mailbox = message.mailbox AND c.uid = message.uid);
"#,
    r#"
    -- Read the small automation headers once for already cached inbox mail.
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
"#,
    "CREATE INDEX IF NOT EXISTS message_cross_account ON message(message_id, folder, account);",
    r#"
    -- Preserve the numbering namespace of pre-1.0 attachments. Raw MIME
    -- bodies are not stored in this database (only rendered text/HTML).
    -- Resolve these local ordinals against the root message on retrieval;
    -- the next full-body sync replaces them with untagged global IDs.
    UPDATE attachment SET part = part | 2147483648;
    UPDATE vault_card SET data = json_set(data, '$.file', json_extract(data, '$.file') | 2147483648)
     WHERE json_type(data, '$.file') = 'integer';
    CREATE TABLE IF NOT EXISTS attachment_unavailable (
        account INTEGER NOT NULL, mailbox TEXT NOT NULL, uid INTEGER NOT NULL, part INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid, part),
        FOREIGN KEY (account, mailbox, uid, part) REFERENCES attachment(account, mailbox, uid, part) ON DELETE CASCADE
    );
"#,
    r#"
    -- Every message sent goes through the outbox, and where it stands is
    -- kept (see outbox.rs): queued, sending (claimed by `claim` at
    -- `claimed_at`), unknown, unfiled, filing or refused. `undo` marks
    -- mail sent with Undo, whose send_at ends the Undo window.
    -- The columns are added by `migrate` first (OUTBOX_STATES): SQLite
    -- can't add a column only when it is missing, and this must be safe
    -- to run again.
    UPDATE outbox SET state = 'refused' WHERE error IS NOT NULL AND state = 'queued';
    CREATE INDEX IF NOT EXISTS outbox_state ON outbox(account, state);
"#,
    r#"
    -- What a kept body proves about itself: DMARC passed for the domain in
    -- From (a brand logo needs it), and a signature of that domain covers
    -- the list headers (one-click unsubscribe needs it). Bodies kept
    -- before prove neither.
    -- Their columns, and pec_receipt.verified (a receipt whose provider
    -- signature was checked; those kept before show as unverified until
    -- their body is read again), are added by `Store::migrate`, so that
    -- this runs again safely.
    -- Logos were kept per domain, whatever message asked: looked up again
    -- for verified messages only.
    DELETE FROM sender_picture WHERE kind = 'logo';
"#,
    r#"
    -- Muted conversations: new mail in them arrives read and silent.
    CREATE TABLE IF NOT EXISTS muted_thread (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        thread  TEXT NOT NULL,
        PRIMARY KEY (account, thread)
    );
"#,
    r#"
    -- What a kept message asks of its reader, read with its body: a read
    -- receipt (RFC 8098) and where it would go, and its priority.
    -- `receipt` is 0 while unanswered, 1 once sent, 2 once declined;
    -- `receipt_id` is the Message-ID of the receipt put in the outbox,
    -- so taking it out of there undoes the answer.
    CREATE TABLE IF NOT EXISTS message_asks (
        account            INTEGER NOT NULL,
        mailbox            TEXT NOT NULL,
        uid                INTEGER NOT NULL,
        receipt_to         TEXT,
        return_path        TEXT,
        original_recipient TEXT,
        high_priority      INTEGER NOT NULL DEFAULT 0,
        receipt            INTEGER NOT NULL DEFAULT 0,
        receipt_id         TEXT,
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    -- Senders an account never sends read receipts to.
    CREATE TABLE IF NOT EXISTS receipt_never (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email   TEXT NOT NULL COLLATE NOCASE,
        PRIMARY KEY (account, email)
    );
    -- Contact groups: a name for a list of addresses, typed in To, Cc or
    -- Bcc to add them all. A row is named by a random `uid` and carries
    -- `updated_at` and a `deleted` mark, so a per-row merge (the sync
    -- space's format 2) can carry it between devices later.
    CREATE TABLE IF NOT EXISTS contact_group (
        uid        TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        addresses  TEXT NOT NULL DEFAULT '[]',
        updated_at INTEGER NOT NULL,
        deleted    INTEGER NOT NULL DEFAULT 0
    );
    -- What a message in the outbox was written with besides its text,
    -- so it opens again the same: its pictures, and (columns added by
    -- `migrate` first, COMPOSE_OPTIONS, so this runs again safely) plain
    -- text, the read receipt asked for and its priority.
    CREATE TABLE IF NOT EXISTS outbox_image (
        outbox   INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        cid      TEXT NOT NULL,
        name     TEXT NOT NULL,
        mime     TEXT NOT NULL,
        data     BLOB NOT NULL,
        PRIMARY KEY (outbox, position)
    );
"#,
    // 66. Indexes for the lookups that walked every message, and the
    // tables of the work done in the background (see `Store::maintain`).
    // Only CREATEs and one small INSERT: no row of `message` is rewritten
    // here, so it takes a moment on any mailbox.
    r#"
    -- A sender's mail, by address in any case: sender sheets, the
    -- impostor check, Waiting's list check, frequent contacts.
    CREATE INDEX IF NOT EXISTS message_by_sender ON message(lower(from_email), received_at);
    -- Other addresses that carry the same full name.
    CREATE INDEX IF NOT EXISTS message_by_name ON message(lower(trim(from_name)));
    -- Recent mail of an account, for replies without References.
    CREATE INDEX IF NOT EXISTS message_by_account_date ON message(account, received_at);
    -- What each sync round still has to look at: small, since they only
    -- hold the rows still waiting.
    CREATE INDEX IF NOT EXISTS message_list_unchecked ON message(account, mailbox, uid)
        WHERE list_checked = 0;
    CREATE INDEX IF NOT EXISTS message_vault_unchecked ON message(account, mailbox, received_at)
        WHERE vault_checked = 0;
    CREATE INDEX IF NOT EXISTS message_files_unchecked ON message(account, mailbox, received_at)
        WHERE files_checked = 0;
    CREATE INDEX IF NOT EXISTS message_hidden ON message(account, mailbox, uid) WHERE hidden = 1;
    -- Counting conversations, and unread mail, reads the indexes alone:
    -- the walk down a folder and the look for a newer message of each
    -- thread.
    DROP INDEX IF EXISTS message_by_folder;
    CREATE INDEX message_by_folder
        ON message(folder, received_at DESC, account, uid DESC, hidden, thread, flags);
    DROP INDEX IF EXISTS message_by_thread;
    CREATE INDEX message_by_thread
        ON message(account, thread, folder, hidden, received_at DESC, uid);
    -- Bodies whose sender a server vouched for.
    CREATE INDEX IF NOT EXISTS message_body_verified ON message_body(account, mailbox, uid)
        WHERE verified = 1;
    -- Bodies still here: the ones a clean-up of old mail looks at. A body
    -- let go keeps its row with format -1 (and whether its sender was
    -- verified), and is fetched again when opened.
    CREATE INDEX IF NOT EXISTS message_body_kept ON message_body(account, mailbox, uid)
        WHERE format >= 0;
    -- The addresses lists take requests to leave at (List-Unsubscribe
    -- mailto:), so Waiting knows them without reading every message.
    CREATE TABLE IF NOT EXISTS list_mailto (
        email TEXT PRIMARY KEY
    ) WITHOUT ROWID;
    -- Accounts whose mail is being removed, a few thousand rows at a time;
    -- they are no longer listed, and a removal cut short goes on.
    CREATE TABLE IF NOT EXISTS account_removal (
        account INTEGER PRIMARY KEY REFERENCES account(id) ON DELETE CASCADE
    );
    -- Work on many rows, done in small steps in the background and taken
    -- up again where it stopped: never inside a migration.
    CREATE TABLE IF NOT EXISTS maintenance (
        job    TEXT PRIMARY KEY,
        cursor INTEGER NOT NULL DEFAULT 0
    );
    INSERT OR IGNORE INTO maintenance (job) VALUES ('list_mailto');
    -- What a folder looked like at the end of its last complete sync, so
    -- an unchanged folder isn't listed again, and how far the look at old
    -- flags has come on servers without CONDSTORE.
    CREATE TABLE IF NOT EXISTS mailbox_scan (
        account      INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox      TEXT NOT NULL,
        uid_validity INTEGER NOT NULL,
        uid_next     INTEGER NOT NULL,
        messages     INTEGER NOT NULL,
        flags_below  INTEGER,
        PRIMARY KEY (account, mailbox)
    );
"#,
    r#"
    -- Per-row sync (space format 2). Account ids are never given again:
    -- the highest one ever used is kept as removals happen, and new
    -- accounts start above it. Settings left by removed accounts go.
    CREATE TABLE IF NOT EXISTS account_id_floor (next INTEGER NOT NULL);
    INSERT INTO account_id_floor (next)
        SELECT COALESCE(MAX(id), 0) FROM account
        WHERE NOT EXISTS (SELECT 1 FROM account_id_floor);
    CREATE TRIGGER IF NOT EXISTS account_id_floor_up AFTER DELETE ON account BEGIN
        UPDATE account_id_floor SET next = MAX(next, old.id);
    END;
    DELETE FROM setting WHERE
        (key GLOB 'account.[0-9]*.*'
            AND CAST(substr(key, 9, instr(substr(key, 9), '.') - 1) AS INTEGER)
                NOT IN (SELECT id FROM account))
     OR (key GLOB 'notify.loud.[0-9]*'
            AND CAST(substr(key, 13) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'rules.sorted.[0-9]*'
            AND CAST(substr(key, 14) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'labels.local.[0-9]*'
            AND CAST(substr(key, 14) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'nightly.unopened.[0-9]*'
            AND CAST(substr(key, 18) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'sign_in.told.[0-9]*'
            AND CAST(substr(key, 14) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'draft.signature.[0-9]*.*'
            AND CAST(substr(key, 17, instr(substr(key, 17), '.') - 1) AS INTEGER)
                NOT IN (SELECT id FROM account));
    -- The global id of each synced row that has no natural one, and what
    -- this device keeps of the space (space_merge::Local).
    CREATE TABLE IF NOT EXISTS space_map (
        tbl   TEXT NOT NULL,
        local TEXT NOT NULL,
        gid   TEXT NOT NULL,
        PRIMARY KEY (tbl, gid),
        UNIQUE (tbl, local)
    );
    CREATE TABLE IF NOT EXISTS space_state (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
"#,
    r#"
    -- Address books read from the person's own server (CardDAV; later
    -- Microsoft Graph and JMAP), to suggest recipients. Read-only copies:
    -- passwords and tokens are in the system keychain. An account's
    -- contacts are on when it has a row here; turning them off deletes
    -- the rows, and the cards go with them.
    CREATE TABLE IF NOT EXISTS address_book (
        id          INTEGER PRIMARY KEY,
        account     INTEGER REFERENCES account(id) ON DELETE CASCADE,
        kind        TEXT NOT NULL,
        home        TEXT NOT NULL DEFAULT '',
        url         TEXT NOT NULL,
        name        TEXT NOT NULL,
        username    TEXT NOT NULL DEFAULT '',
        sync_token  TEXT,
        ctag        TEXT,
        synced      INTEGER,
        error       TEXT,
        error_at    INTEGER,
        -- The servers its discovery trusted with the sign-in
        -- (dav::Trusted::to_text), so syncs trust the same ones.
        trust       TEXT NOT NULL DEFAULT ''
    );
    -- One row per account and address: an address book of no account
    -- (NULL, which UNIQUE would count as always different) too.
    CREATE UNIQUE INDEX IF NOT EXISTS address_book_by_url
        ON address_book (ifnull(account, 0), url);
    CREATE TABLE IF NOT EXISTS contact_card (
        id      INTEGER PRIMARY KEY,
        book    INTEGER NOT NULL REFERENCES address_book(id) ON DELETE CASCADE,
        href    TEXT NOT NULL,
        etag    TEXT NOT NULL,
        uid     TEXT,
        name    TEXT NOT NULL,
        org     TEXT NOT NULL DEFAULT '',
        photo   BLOB,
        UNIQUE (book, href)
    );
    CREATE TABLE IF NOT EXISTS contact_email (
        card   INTEGER NOT NULL REFERENCES contact_card(id) ON DELETE CASCADE,
        email  TEXT NOT NULL,
        label  TEXT NOT NULL DEFAULT '',
        pref   INTEGER NOT NULL DEFAULT 0
    );
    -- A sender's photo, the preferred address first; and the addresses to
    -- suggest, read in that order without sorting them each time.
    CREATE INDEX IF NOT EXISTS contact_email_email ON contact_email (email, pref DESC, card);
    CREATE INDEX IF NOT EXISTS contact_email_pref ON contact_email (pref DESC, card);
    CREATE INDEX IF NOT EXISTS contact_email_card ON contact_email (card);
    -- The servers a CalDAV account's discovery trusted with the sign-in
    -- (dav::Trusted::to_text), so refreshes trust the same ones. Each
    -- device keeps its own, out of the sync space: a source without it
    -- trusts what its home and account give.
    CREATE TABLE IF NOT EXISTS calendar_trust (
        source INTEGER PRIMARY KEY REFERENCES calendar_source(id) ON DELETE CASCADE,
        trust  TEXT NOT NULL
    );
"#,
    r#"
    -- Why a calendar source could not be read the last time (a server
    -- not trusted with the sign-in, a wrong password, no answer), and
    -- when: what was read before stays. Each device reads its sources,
    -- so this stays out of the sync space.
    CREATE TABLE IF NOT EXISTS calendar_error (
        source INTEGER PRIMARY KEY REFERENCES calendar_source(id) ON DELETE CASCADE,
        error  TEXT NOT NULL,
        at     INTEGER NOT NULL
    );
"#,
    r#"
    -- The people the mail knows, to suggest as an address is typed
    -- (`Store::suggest_recipients`) without reading every message each
    -- time: per account, when they were last written to (a Sent message,
    -- 0 never) and when they last wrote (0 never), with the name of their
    -- newest message. Made from the mail, so each device keeps its own,
    -- out of the sync space; an account's rows go with it.
    CREATE TABLE IF NOT EXISTS correspondent (
        email     TEXT NOT NULL,
        account   INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        name      TEXT NOT NULL DEFAULT '',
        last_to   INTEGER NOT NULL DEFAULT 0,
        last_from INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (email, account)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS correspondent_account ON correspondent (account);
    -- What a correspondent is found by as it is typed: the address, the
    -- whole name and each word of it, in lower case.
    CREATE TABLE IF NOT EXISTS correspondent_key (
        key     TEXT NOT NULL,
        email   TEXT NOT NULL,
        account INTEGER NOT NULL,
        PRIMARY KEY (key, email, account),
        FOREIGN KEY (email, account) REFERENCES correspondent (email, account)
            ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS correspondent_key_of ON correspondent_key (email, account);
    -- The messages that came, went or changed since `correspondent` was
    -- last brought up to date (`gone` 1: as they were before), read by
    -- `note_correspondents`. An account being removed queues nothing.
    CREATE TABLE IF NOT EXISTS correspondent_change (
        id          INTEGER PRIMARY KEY,
        account     INTEGER NOT NULL,
        folder      TEXT NOT NULL,
        newsletter  INTEGER NOT NULL,
        from_email  TEXT NOT NULL,
        from_name   TEXT NOT NULL,
        recipients  TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        gone        INTEGER NOT NULL
    );
    CREATE TRIGGER IF NOT EXISTS correspondent_came AFTER INSERT ON message
    WHEN new.hidden = 0 AND new.account NOT IN (SELECT account FROM account_removal)
    BEGIN
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        VALUES (new.account, new.folder, new.newsletter, new.from_email, new.from_name,
                new.recipients, new.received_at, 0);
    END;
    CREATE TRIGGER IF NOT EXISTS correspondent_went AFTER DELETE ON message
    WHEN old.hidden = 0 AND old.account NOT IN (SELECT account FROM account_removal)
    BEGIN
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        VALUES (old.account, old.folder, old.newsletter, old.from_email, old.from_name,
                old.recipients, old.received_at, 1);
    END;
    CREATE TRIGGER IF NOT EXISTS correspondent_changed
    AFTER UPDATE OF hidden, folder, newsletter, from_email, from_name, recipients, received_at
    ON message
    WHEN (old.hidden = 0 OR new.hidden = 0)
     AND (old.hidden IS NOT new.hidden OR old.folder IS NOT new.folder
          OR old.newsletter IS NOT new.newsletter OR old.from_email IS NOT new.from_email
          OR old.from_name IS NOT new.from_name OR old.recipients IS NOT new.recipients
          OR old.received_at IS NOT new.received_at)
     AND new.account NOT IN (SELECT account FROM account_removal)
    BEGIN
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        SELECT old.account, old.folder, old.newsletter, old.from_email, old.from_name,
               old.recipients, old.received_at, 1
        WHERE old.hidden = 0;
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        SELECT new.account, new.folder, new.newsletter, new.from_email, new.from_name,
               new.recipients, new.received_at, 0
        WHERE new.hidden = 0;
    END;
    -- The mail kept before is read in the background (`Store::maintain`),
    -- queued here so a migration cut short never leaves it unread.
    INSERT OR IGNORE INTO maintenance (job)
    SELECT 'correspondents' WHERE EXISTS (SELECT 1 FROM message);
"#,
    r#"
    -- Certified mail (PEC) is ordinary mail: its receipts have no list or
    -- table of their own. The ones kept out of the inbox go back to it in
    -- `Store::migrate`, before this runs.
    DROP TABLE IF EXISTS pec_receipt;
"#,
    r#"
    -- Starred mail, which every folder may hold: its list and its count
    -- read this and not every message. Small, with the starred rows only,
    -- in the list's own order (see `starred` in mailbox.rs).
    CREATE INDEX IF NOT EXISTS message_starred
        ON message(received_at DESC, account, uid DESC, mailbox)
        WHERE (flags & 2) <> 0 AND hidden = 0;
"#,
    r#"
    -- Previews of files were kept by name alone, so two files of one
    -- message with the same name shared one. Kept by part now; those that
    -- can't be told apart are made again when they are next shown.
    CREATE TABLE attachment_thumb_by_part (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        part    INTEGER NOT NULL,
        name    TEXT NOT NULL,
        data    BLOB NOT NULL,
        PRIMARY KEY (account, mailbox, uid, part),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    INSERT INTO attachment_thumb_by_part (account, mailbox, uid, part, name, data)
        SELECT t.account, t.mailbox, t.uid, a.part, t.name, t.data
        FROM attachment_thumb t JOIN attachment a USING (account, mailbox, uid, name)
        WHERE NOT EXISTS (SELECT 1 FROM attachment b
            WHERE b.account = a.account AND b.mailbox = a.mailbox AND b.uid = a.uid
              AND b.name = a.name AND b.part <> a.part);
    DROP TABLE attachment_thumb;
    ALTER TABLE attachment_thumb_by_part RENAME TO attachment_thumb;
"#,
];

/// Saved searches (`saved_search`, kept on this device for now: the sync
/// space can carry it later by `uuid`, last change winning by
/// `updated_at`), and the messages a server search brought here
/// (`server_found`), which the database's growth rules may let go first.
pub(super) const SEARCH_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS saved_search (
        id         INTEGER PRIMARY KEY,
        uuid       TEXT NOT NULL UNIQUE,
        name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
        query      TEXT NOT NULL,
        position   INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS server_found (
        account      INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox      TEXT NOT NULL,
        uid          INTEGER NOT NULL,
        uid_validity INTEGER NOT NULL,
        found_at     INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE TRIGGER IF NOT EXISTS server_found_gone AFTER DELETE ON message
    BEGIN
        DELETE FROM server_found
         WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
";

/// What keeps a draft's copies apart: `draft_place` hands out the numbers
/// of drafts waiting on this device (never the same twice, so a compose
/// pane left open can't name another draft's row) and says where each one
/// went once it was saved on its server. `outbox_number` does the first for
/// the outbox: what is still said about a message that went (its outcome,
/// an Undo left on screen) never lands on a newer one. An account's number can be given
/// out again once it is removed: the copies kept in it are forgotten with
/// it, never looked for in another account.
pub(super) const DRAFT_PLACES: &str = "
    CREATE TABLE IF NOT EXISTS draft_place (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        account    INTEGER REFERENCES account(id) ON DELETE CASCADE,
        mailbox    TEXT,
        message_id TEXT
    );
    INSERT OR IGNORE INTO draft_place (id) SELECT id FROM draft_waiting;
    CREATE TABLE IF NOT EXISTS outbox_number (id INTEGER PRIMARY KEY AUTOINCREMENT);
    INSERT OR IGNORE INTO outbox_number (id) SELECT id FROM outbox;
    CREATE TRIGGER IF NOT EXISTS draft_copy_account_gone AFTER DELETE ON account
    BEGIN
        UPDATE draft_waiting SET earlier_account = NULL WHERE earlier_account = old.id;
        UPDATE outbox SET saved_account = NULL WHERE saved_account = old.id;
    END;
";

/// Number of the migration that made `written_to`, filled from the Sent
/// mail already kept.
pub(super) const WRITTEN_TO: usize = 54;

/// Number of the migration that keeps where each outbox message stands;
/// its columns are added before it runs (see `migrate`).
pub(super) const OUTBOX_STATES: usize = 62;

/// Number of the migration that keeps compose's options with outbox
/// mail; its outbox columns are added before it runs (see `migrate`).
pub(super) const COMPOSE_OPTIONS: usize = OUTBOX_STATES + 3;

/// Number of the migration that let go of certified-mail (PEC) receipts;
/// the ones kept out of the inbox are filed in it first (see `migrate`).
pub(super) const RECEIPTS_TO_INBOX: usize = 71;

/// Number of the migration that keeps the previews of files by part.
#[cfg(test)]
pub(super) const THUMBS_BY_PART: usize = 73;

/// Number of the migration after which stored previews are cleaned again.
pub(super) const CLEAN_PREVIEWS: usize = 38;

/// Number of the migration that made `correspondent`, filled from the mail
/// already kept by the `correspondents` job of `Store::maintain`, which the
/// migration queues itself.
#[cfg(test)]
pub(super) const CORRESPONDENTS: usize = 70;
