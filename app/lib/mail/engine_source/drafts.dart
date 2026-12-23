part of '../engine_source.dart';

/// Drafts: saved, opened and thrown away.
mixin _EngineDrafts on _EngineState {
  @override
  Future<int> draftCount() =>
      engine.folderCount(folder: engine.MailFolder.drafts, unread: false);

  @override
  Future<DraftCopy> saveDraft(Draft draft) async {
    try {
      final r = await engine.saveDraft(message: _outgoing(draft));
      return DraftCopy(r.accountId, r.mailbox, r.uid);
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<Draft> openDraft(MailRow row) async {
    final m = await engine.openDraft(
      draft: engine.MessageRef(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      ),
    );
    return Draft(
      accountId: m.accountId,
      fromEmail: m.fromEmail,
      to: m.to,
      cc: m.cc,
      bcc: m.bcc,
      subject: m.subject,
      body: m.body.replaceAll('\r\n', '\n'),
      inReplyTo: m.inReplyTo,
      references: m.references,
      files: [for (final f in m.files) DraftFile(f.name, f.data)],
      signatureId: m.signatureId,
      signaturePicked: m.signaturePicked,
      copy: DraftCopy(row.accountId, row.mailbox, row.uid),
      marks: _dartMarks(m.body.replaceAll('\r\n', '\n'), m.marks),
      images: _draftImages(m.images),
      plainText: m.plainText,
      readReceipt: m.readReceipt,
      highPriority: m.highPriority,
    );
  }

  @override
  Future<void> discardDraft(DraftCopy copy) async {
    try {
      try {
        await engine.discardDraft(draft: _ref(copy)!);
      } on engine.EngineError {
        // Offline: to Trash once back, as a delete waits.
        await engine.applyMessageAction(
          messages: [_ref(copy)!],
          action: engine.MessageAction.delete,
        );
      }
    } finally {
      _changes.add(null);
    }
  }
}

engine.MessageRef? _ref(DraftCopy? copy) => copy == null
    ? null
    : engine.MessageRef(
        accountId: copy.accountId,
        mailbox: copy.mailbox,
        uid: copy.uid,
      );

engine.OutgoingMessage _outgoing(Draft draft) => engine.OutgoingMessage(
  accountId: draft.accountId,
  fromEmail: draft.fromEmail,
  to: draft.to,
  cc: draft.cc,
  bcc: draft.bcc,
  subject: draft.subject,
  body: draft.body,
  // A reply to a message without Message-ID has nothing to point at.
  inReplyTo: (draft.inReplyTo?.isEmpty ?? true) ? null : draft.inReplyTo,
  references: draft.references,
  signatureId: draft.signatureId,
  signaturePicked: draft.signaturePicked,
  files: [
    for (final f in draft.files)
      engine.OutgoingFile(name: f.name, data: f.data),
  ],
  draft: _ref(draft.copy),
  remindAt: switch (draft.remindAt) {
    final at? => at.millisecondsSinceEpoch ~/ 1000,
    null => null,
  },
  marks: _engineMarks(draft.body, draft.marks),
  images: [
    for (final i in draft.images)
      engine.InlineImageData(name: i.name, mime: i.mime, data: i.data),
  ],
  plainText: draft.plainText,
  readReceipt: draft.readReceipt,
  highPriority: draft.highPriority,
);

List<DraftImage> _draftImages(List<engine.InlineImageData> images) => [
  for (final i in images) DraftImage(i.name, i.mime, i.data),
];

/// [marks] counted in characters, as the engine counts them, from Dart's
/// UTF-16 offsets into [text].
List<engine.BodyMark> _engineMarks(String text, List<BodyMark> marks) {
  int chars(int at) => text.substring(0, at.clamp(0, text.length)).runes.length;
  return [
    for (final m in marks)
      engine.BodyMark(
        kind: switch (m.kind) {
          BodyMarkKind.bold => engine.BodyMarkKind.bold,
          BodyMarkKind.italic => engine.BodyMarkKind.italic,
          BodyMarkKind.link => engine.BodyMarkKind.link,
        },
        start: chars(m.start),
        end: chars(m.end),
        url: m.url,
      ),
  ];
}

/// The engine's [marks], counted in characters, as offsets into [text].
List<BodyMark> _dartMarks(String text, List<engine.BodyMark> marks) {
  if (marks.isEmpty) return const [];
  final offsets = [0];
  for (final r in text.runes) {
    offsets.add(offsets.last + (r > 0xFFFF ? 2 : 1));
  }
  int at(int char) => offsets[char.clamp(0, offsets.length - 1)];
  return [
    for (final m in marks)
      BodyMark(
        switch (m.kind) {
          engine.BodyMarkKind.bold => BodyMarkKind.bold,
          engine.BodyMarkKind.italic => BodyMarkKind.italic,
          engine.BodyMarkKind.link => BodyMarkKind.link,
        },
        at(m.start),
        at(m.end),
        m.url,
      ),
  ];
}
