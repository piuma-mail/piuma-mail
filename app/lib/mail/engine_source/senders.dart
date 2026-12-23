part of '../engine_source.dart';

/// Senders: who they are, their picture, and the privacy they are read with.
mixin _EngineSenders on _EngineState, _EngineFiles {
  @override
  bool noReplySender(MailRow row) {
    try {
      return engine.noReplyAddress(email: row.fromEmail);
    } catch (_) {
      return false;
    }
  }

  @override
  bool byPerson(MailRow row) {
    try {
      return engine.messageByPerson(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      );
    } catch (_) {
      return true;
    }
  }

  @override
  Future<void> setSenderSide(String email, bool? people) async {
    await engine.setSenderSide(email: email, people: people);
    _changes.add(null);
  }

  @override
  Future<SenderBrief?> senderBrief(String email) async {
    final b = engine.senderBrief(email: email);
    if (b == null) return null;
    return SenderBrief(recent: b.recent, topic: b.topic, waiting: b.waiting);
  }

  @override
  Future<List<AttachedFile>> senderFiles(String email) async => [
    for (final f in await engine.senderFiles(email: email)) _file(f),
  ];

  @override
  Future<List<SenderAddress>> senderAddresses(String email) async => [
    for (final a in await engine.senderAddresses(email: email))
      SenderAddress(
        email: a.email,
        accountId: a.accountId,
        emails: a.emails,
        verified: a.verified,
      ),
  ];

  @override
  Future<SenderStats> senderStats(String email) async {
    final s = engine.senderStats(email: email);
    return SenderStats(
      recent: s.recent,
      opened: s.opened,
      inNewsletters: s.inNewsletters,
    );
  }

  @override
  Future<void> setTrusted(String email, bool trusted) async {
    await engine.setSenderTrusted(email: email, trusted: trusted);
    if (!_disposed) _changes.add(null);
  }

  @override
  Future<bool> isMuted(String email) async => engine.senderMuted(email: email);

  @override
  Future<void> setMuted(String email, bool muted) async {
    await engine.setSenderMuted(email: email, muted: muted);
    if (!_disposed) _changes.add(null);
  }

  @override
  Future<bool> isBlocked(String email) async =>
      engine.senderBlocked(email: email);

  @override
  Future<void> setBlocked(String email, bool blocked) async {
    await engine.setSenderBlocked(email: email, blocked: blocked);
    if (!_disposed) _changes.add(null);
  }

  @override
  Future<List<TrustedSender>> trustedSenders() async => [
    for (final t in await engine.trustedSenders())
      TrustedSender(
        email: t.email,
        name: t.name,
        since: DateTime.fromMillisecondsSinceEpoch(t.since * 1000),
      ),
  ];

  @override
  Future<PrivacySettings> privacySettings() async {
    final s = await engine.privacySettings();
    return PrivacySettings(
      blockImages: s.blockImages,
      stopPixels: s.stopPixels,
      cleanLinks: s.cleanLinks,
      warnLinks: s.warnLinks,
      verifiedSender: s.verifiedSender,
      senderPictures: s.senderPictures,
      websiteIcons: s.websiteIcons,
    );
  }

  @override
  bool senderVerified(MailRow row) {
    try {
      return engine.senderVerified(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      );
    } on engine.EngineError {
      return false;
    }
  }

  @override
  Future<SenderWarning?> senderWarning(MailRow row) async {
    try {
      final w = await engine.senderWarning(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      );
      if (w == null) return null;
      return SenderWarning(
        kind: switch (w.kind) {
          engine.SenderWarningKind.looksLike => SenderWarningKind.looksLike,
          engine.SenderWarningKind.brand => SenderWarningKind.brand,
          engine.SenderWarningKind.dmarcFailed => SenderWarningKind.dmarcFailed,
        },
        domain: w.domain,
        like: w.like,
        likeCount: w.likeCount,
        brand: w.brand,
        dmarcFailed: w.dmarcFailed,
        signedBy: w.signedBy,
        sentBy: w.sentBy,
      );
    } on engine.EngineError {
      return null;
    }
  }

  final _contactPhotos = ContactPhotos();
  bool? _picturesOn;

  @override
  Future<Uint8List?> senderPicture(
    String email, {
    MailRow? row,
    bool opened = false,
  }) async {
    if (ContactPhotos.supported &&
        (_picturesOn ??= (await engine.privacySettings()).senderPictures)) {
      final photo = await _contactPhotos.of(email);
      if (photo != null) return photo;
    }
    return engine.senderPicture(
      email: email,
      accountId: row?.accountId,
      mailbox: row?.mailbox,
      uid: row?.uid,
      opened: opened,
    );
  }

  @override
  void contactsChanged() {
    _contactPhotos.forget();
    super.contactsChanged();
  }

  @override
  Future<void> setPrivacySettings(PrivacySettings s) async {
    await engine.setPrivacySettings(
      settings: engine.PrivacySettings(
        blockImages: s.blockImages,
        stopPixels: s.stopPixels,
        cleanLinks: s.cleanLinks,
        warnLinks: s.warnLinks,
        verifiedSender: s.verifiedSender,
        senderPictures: s.senderPictures,
        websiteIcons: s.websiteIcons,
      ),
    );
    _picturesOn = s.senderPictures;
    _contactPhotos.forget();
    pictures.clear();
  }

  @override
  Future<PrivacyStats> privacyStats() async {
    final s = await engine.privacyStats(days: 30);
    return PrivacyStats(
      trackers: s.trackers,
      pixels: s.pixels,
      linksCleaned: s.linksCleaned,
      suspiciousLinks: s.suspiciousLinks,
    );
  }
}
