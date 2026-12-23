part of '../engine_source.dart';

/// Email files opened from outside the app.
mixin _EngineEml on _EngineReading {
  @override
  Future<EmlMessage> openEml(String path) async {
    try {
      final f = await outside.openEml(path: path);
      return EmlMessage(
        path: path,
        fromName: f.fromName,
        fromEmail: f.fromEmail,
        to: f.to,
        cc: f.cc,
        subject: f.subject,
        date: switch (f.date) {
          final d? => DateTime.fromMillisecondsSinceEpoch(d.toInt() * 1000),
          null => null,
        },
        readable: _readableOf(f.readable),
      );
    } on engine.EngineError catch (e) {
      throw EmlException(
        e.kind == engine.ErrorKind.tooBig
            ? EmlProblem.tooLarge
            : EmlProblem.notMail,
      );
    }
  }

  @override
  Future<String> saveEmlAttachment(EmlMessage m, MailAttachment a) async {
    Future<String> saveIn(Directory folder) => outside.saveEmlAttachment(
      path: m.path,
      partId: a.part,
      folder: folder.path,
    );
    if (!PhoneFiles.android) return saveIn(await _downloads());
    final staged = await saveIn(await _staging());
    if (await PhoneFiles.toDownloads(staged) case final moved?) return moved;
    await File(staged).delete();
    return saveIn(await _downloads());
  }

  @override
  Future<void> importEml(EmlMessage m, int accountId, String mailbox) async {
    await outside.importEml(
      accountId: accountId,
      mailbox: mailbox,
      path: m.path,
    );
    // The folder shows it once its next round brings it in.
    refreshFolder(accountId, mailbox).ignore();
  }
}
