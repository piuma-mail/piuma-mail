part of '../engine_source.dart';

MailNotice _notice(engine.MailNotice n) => MailNotice(
  accountId: n.accountId,
  mailbox: n.mailbox,
  uid: n.uid,
  sender: n.sender,
  senderEmail: n.senderEmail,
  subject: n.subject,
  preview: n.preview,
  count: n.count,
  people: n.people,
  vault: switch (n.reminder) {
    final r? => VaultNotice(
      dueIn: r.dueIn,
      merchant: r.merchant,
      title: r.title,
      time: r.time,
      amount: r.amount,
      currency: r.currency,
    ),
    null => null,
  },
  silent: n.silent,
  away: switch (n.away) {
    final a? => AwayNotice(emails: a.emails, people: a.people, names: a.names),
    null => null,
  },
  noReply: switch (n.noReply) {
    final r? => NoReplyNotice(sentDaysAgo: r.sentDaysAgo),
    null => null,
  },
);

SyncDeviceKind _kind(String k) => switch (k) {
  'phone' => SyncDeviceKind.phone,
  'tablet' => SyncDeviceKind.tablet,
  _ => SyncDeviceKind.laptop,
};

DateTime _at(int unix) => DateTime.fromMillisecondsSinceEpoch(unix * 1000);

List<engine.MessageRef> _refs(List<MailRow> rows) => [
  for (final r in {for (final row in rows) ...row.actionCopies})
    engine.MessageRef(accountId: r.accountId, mailbox: r.mailbox, uid: r.uid),
];

MailRow _row(
  engine.InboxRow r, [
  MailFolder folder = MailFolder.inbox,
  bool listed = true,
]) => MailRow(
  copies: [
    for (final c in r.copies)
      (accountId: c.accountId, mailbox: c.mailbox, uid: c.uid),
  ],
  accountId: r.accountId,
  mailbox: r.mailbox,
  uid: r.uid,
  fromName: r.fromName,
  fromEmail: r.fromEmail,
  subject: r.subject,
  preview: r.preview,
  receivedAt: DateTime.fromMillisecondsSinceEpoch(r.receivedAt * 1000),
  seen: r.seen,
  messageId: r.messageId,
  references: r.references,
  replyTo: r.replyTo,
  to: r.to,
  folder: switch (r.folder) {
    engine.MailFolder.inbox => MailFolder.inbox,
    engine.MailFolder.sent => MailFolder.sent,
    engine.MailFolder.archive => MailFolder.archive,
    engine.MailFolder.drafts => MailFolder.drafts,
    engine.MailFolder.newsletters => MailFolder.newsletters,
    engine.MailFolder.snoozed => MailFolder.snoozed,
    null => folder,
  },
  thread: r.thread,
  messages: r.messages,
  listed: listed,
  files: r.files,
  pictures: r.pictures,
  invite: r.invite,
  labels: r.labels,
  starred: r.flagged,
);

FileRisk? _risk(engine.FileRisk? r) => switch (r) {
  null => null,
  engine.FileRisk.program => FileRisk.program,
  engine.FileRisk.disguised => FileRisk.disguised,
  engine.FileRisk.macros => FileRisk.macros,
  engine.FileRisk.locked => FileRisk.locked,
  engine.FileRisk.web => FileRisk.web,
};

Color _parseColor(String hex) =>
    Color(0xFF000000 | int.parse(hex.replaceFirst('#', ''), radix: 16));

String _hex(Color c) =>
    '#${(c.toARGB32() & 0xFFFFFF).toRadixString(16).padLeft(6, '0').toUpperCase()}';
