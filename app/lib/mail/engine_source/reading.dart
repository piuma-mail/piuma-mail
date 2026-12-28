part of '../engine_source.dart';

/// A message or conversation being read: its text, brief and invitation.
mixin _EngineReading on MailSource {
  @override
  Future<String> body(MailRow row) => engine.messageBody(
    accountId: row.accountId,
    mailbox: row.mailbox,
    uid: row.uid,
  );

  @override
  Future<ThreadBrief?> threadBrief(MailRow row) async {
    if (row.thread.isEmpty) return null;
    // A preview can hide a long message. Wait for the selected email's
    // body before applying the own-word threshold, also on first open.
    if (row.messages < 4) {
      await body(row).catchError((Object _) => '');
    }
    final b = await engine.threadBrief(
      accountId: row.accountId,
      thread: row.thread,
    );
    if (b == null) return null;
    return ThreadBrief(
      points: b.points,
      yourTurn: b.yourTurn,
      askedBy: b.askedBy,
      transcript: b.transcript,
    );
  }

  @override
  Future<ThreadBrief?> rewriteBrief(ThreadBrief brief) =>
      OnDeviceModel.instance.rewrite(brief);

  @override
  Future<Readable> readable(MailRow row) async => _readableOf(
    await engine.messageReadable(
      accountId: row.accountId,
      mailbox: row.mailbox,
      uid: row.uid,
      utcOffsetMinutes: DateTime.now().timeZoneOffset.inMinutes,
    ),
  );

  /// The engine's safe reading of a message, for the reader: a synced
  /// one's, or an email file's.
  Readable _readableOf(engine.ReadableMessage r) => Readable(
    blocks: [
      for (final b in r.blocks)
        BodyBlock(
          kind: BlockKind.values.byName(b.kind.name),
          level: b.level,
          quote: b.quote,
          marker: b.marker,
          spans: [
            for (final s in b.spans)
              BodySpan(
                s.text,
                bold: s.bold,
                italic: s.italic,
                code: s.code,
                link: s.link,
                suspicious: s.suspicious,
              ),
          ],
          image: b.image == null
              ? null
              : BodyImage(
                  url: b.image!.url,
                  data: b.image!.data,
                  alt: b.image!.alt,
                  width: b.image!.width,
                  height: b.image!.height,
                  link: b.image!.link,
                ),
        ),
    ],
    remoteImages: r.remoteImages,
    trackers: [
      for (final t in r.trackers)
        StoppedTracker(
          TrackerKind.values.byName(t.kind.name),
          t.host,
          count: t.count,
        ),
    ],
    linksCleaned: r.linksCleaned,
    trusted: r.trusted,
    blockImages: r.blockImages,
    attachments: [
      for (final a in r.attachments)
        MailAttachment(
          part: a.partId,
          name: a.name,
          mime: a.mime,
          size: a.size.toInt(),
          risk: _risk(a.risk),
        ),
    ],
    layout: r.layout,
    language: r.language,
    invite: switch (r.invite) {
      final i? => _invite(i),
      null => null,
    },
    dates: [
      for (final d in r.dates)
        FoundDate(
          block: d.block,
          start: d.start,
          end: d.end,
          at: _wallClock(d.at.toInt()),
          uid: d.uid,
          addedTo: d.addedTo,
        ),
    ],
  );

  /// A wall-clock time the engine writes as if it were UTC.
  static DateTime _wallClock(int seconds) {
    final u = DateTime.fromMillisecondsSinceEpoch(seconds * 1000, isUtc: true);
    return DateTime(u.year, u.month, u.day, u.hour, u.minute);
  }

  static InviteAnswer? _answer(engine.InviteAnswer? a) => switch (a) {
    engine.InviteAnswer.accepted => InviteAnswer.accepted,
    engine.InviteAnswer.tentative => InviteAnswer.tentative,
    engine.InviteAnswer.declined => InviteAnswer.declined,
    null => null,
  };

  static InvitePerson _person(engine.InvitePerson p) =>
      InvitePerson(name: p.name, email: p.email, answer: _answer(p.answer));

  static MailInvite _invite(engine.InviteInfo i) {
    // A floating time is the wall clock where the person is.
    DateTime at(int unix) {
      final t = DateTime.fromMillisecondsSinceEpoch(unix * 1000, isUtc: true);
      return i.floating
          ? DateTime(t.year, t.month, t.day, t.hour, t.minute, t.second)
          : t.toLocal();
    }

    return MailInvite(
      method: switch (i.method) {
        engine.InviteMethod.request => InviteMethod.request,
        engine.InviteMethod.cancel => InviteMethod.cancel,
        engine.InviteMethod.reply => InviteMethod.reply,
        engine.InviteMethod.publish => InviteMethod.publish,
      },
      uid: i.uid,
      summary: i.summary,
      location: i.location,
      start: at(i.start),
      end: at(i.end),
      allDay: i.allDay,
      repeats: i.repeats,
      rrule: i.rrule,
      organizer: switch (i.organizer) {
        final o? => _person(o),
        null => null,
      },
      attendees: [for (final a in i.attendees) _person(a)],
      answer: _answer(i.answer),
      yours: i.yours,
    );
  }

  @override
  Future<InviteResult> answerInvite(
    MailRow row,
    InviteAnswer answer, {
    required String subject,
    required String text,
  }) async {
    final sent = await engine.answerInvite(
      accountId: row.accountId,
      mailbox: row.mailbox,
      uid: row.uid,
      answer: switch (answer) {
        InviteAnswer.accepted => engine.InviteAnswer.accepted,
        InviteAnswer.tentative => engine.InviteAnswer.tentative,
        InviteAnswer.declined => engine.InviteAnswer.declined,
      },
      subject: subject,
      text: text,
    );
    return InviteResult(queued: sent.queued, addedTo: sent.addedTo);
  }

  @override
  Future<Uint8List> fetchImage(String url, {String? message}) =>
      engine.fetchImage(url: url, message: message);

  @override
  Future<OriginalDoc> original(MailRow row, {required bool loadImages}) async {
    final o = await engine.messageOriginal(
      accountId: row.accountId,
      mailbox: row.mailbox,
      uid: row.uid,
      loadImages: loadImages,
    );
    return OriginalDoc(
      html: o.html,
      suspicious: {for (final s in o.suspicious) s.link: s.shown},
    );
  }

  @override
  Future<Uint8List> rawMessage(MailRow row) => rep.messageSource(
    accountId: row.accountId,
    mailbox: row.mailbox,
    uid: row.uid,
  );

  @override
  List<MailHeader> headersOf(Uint8List raw) => [
    for (final h in rep.messageHeaders(raw: raw)) MailHeader(h.name, h.value),
  ];

  @override
  Future<void> setThreadMuted(MailRow row, bool muted) => rep.setThreadMuted(
    accountId: row.accountId,
    mailbox: row.mailbox,
    uid: row.uid,
    muted: muted,
  );
}
