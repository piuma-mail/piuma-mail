part of '../engine_source.dart';

/// Reports sent from the app to its makers.
mixin _EngineReports on MailSource {
  @override
  bool get reportsByRelay => fb.feedbackRelayEnabled();

  @override
  Future<void> prepareReport() => fb.feedbackPrepare();

  late final _shake = ValueNotifier<bool>(_shakeSaved());

  static bool _shakeSaved() {
    try {
      return fb.feedbackShake();
    } catch (_) {
      return false;
    }
  }

  @override
  ValueListenable<bool> get shakeToReport => _shake;

  @override
  Future<void> setShakeToReport(bool on) async {
    fb.setFeedbackShake(on_: on);
    _shake.value = on;
  }

  fb.FeedbackDraft _reportDraft(ReportDraft d) => fb.FeedbackDraft(
    kind: switch (d.kind) {
      ReportKind.problem => fb.FeedbackKind.problem,
      ReportKind.idea => fb.FeedbackKind.idea,
    },
    title: d.title,
    description: d.description,
    includeScreenshot: d.includeScreenshot,
    includeLog: d.includeLog,
    device: [
      for (final (k, v) in d.device) fb.FeedbackField(name: k, value: v),
    ],
    screens: d.screens,
  );

  SentReport _sentReport(fb.FeedbackReport r) => SentReport(
    id: r.id,
    kind: switch (r.kind) {
      fb.FeedbackKind.problem => ReportKind.problem,
      fb.FeedbackKind.idea => ReportKind.idea,
    },
    title: r.title,
    created: DateTime.fromMillisecondsSinceEpoch(r.createdAt.toInt() * 1000),
    status: ReportStatus.values.byName(r.status.name),
    nextTry: switch (r.nextTry) {
      final t? => DateTime.fromMillisecondsSinceEpoch(t.toInt() * 1000),
      null => null,
    },
    issue: r.issue,
  );

  @override
  Future<ReportPreview> previewReport(ReportDraft draft) async {
    final p = fb.feedbackPreview(draft: _reportDraft(draft));
    return ReportPreview(report: p.report, log: p.log);
  }

  @override
  Future<SentReport> sendReport(
    ReportDraft draft,
    Uint8List? screenshot,
  ) async => _sentReport(
    await fb.feedbackSubmit(
      draft: _reportDraft(draft),
      screenshot: screenshot,
      attachments: [
        for (final a in draft.attachments)
          fb.FeedbackAttachment(name: a.name, bytes: a.bytes),
      ],
    ),
  );

  @override
  Future<List<SentReport>> reports() async {
    // Whatever is due goes now, while the list is looked at.
    fb.feedbackSendQueued();
    return [for (final r in fb.feedbackReports()) _sentReport(r)];
  }

  @override
  Future<void> retryReport(String id) async => fb.feedbackRetry(id: id);

  @override
  Future<void> deleteReport(String id) async => fb.feedbackDelete(id: id);

  @override
  Future<ReportEmail> reportEmail(String id) async {
    final e = fb.feedbackEmail(id: id);
    return ReportEmail(
      to: e.to,
      subject: e.subject,
      body: e.body,
      files: [
        for (final path in e.attachments)
          if (File(path).existsSync())
            DraftFile(
              path.split(Platform.pathSeparator).last,
              await File(path).readAsBytes(),
            ),
      ],
    );
  }

  @override
  Future<void> reportEmailed(String id) async => fb.feedbackMarkEmailed(id: id);

  @override
  late final ReportPrivacy reportPrivacy = () {
    final p = fb.feedbackPrivacy();
    return ReportPrivacy(
      controller: p.controller,
      contact: p.contact,
      url: p.url,
      relayHost: p.relayHost,
      filesDays: p.filesDays,
    );
  }();

  @override
  Future<ReportEmail> erasureEmail(String id) async {
    final e = fb.feedbackErasureEmail(id: id);
    return ReportEmail(to: e.to, subject: e.subject, body: e.body);
  }

  @override
  bool get crashWaiting => fb.feedbackCrashWaiting();

  @override
  void dismissCrash() => fb.feedbackDismissCrash();

  @override
  void logLine(String area, String message, {bool error = false}) =>
      fb.feedbackLog(
        level: error ? 'error' : 'info',
        area: area,
        message: message,
      );

  // ---- Reports ----------------------------------------------------------
}
