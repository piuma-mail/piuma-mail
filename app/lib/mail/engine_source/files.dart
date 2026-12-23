part of '../engine_source.dart';

/// Attachments: listed, previewed and saved.
mixin _EngineFiles on MailSource {
  @override
  Future<List<AttachedFile>> attachedFiles({int? account}) async => [
    for (final f in await engine.attachedFiles(account: account)) _file(f),
  ];

  AttachedFile _file(engine.AttachedFile f) => AttachedFile(
    _row(f.row, MailFolder.inbox),
    MailAttachment(
      part: f.partId,
      name: f.name,
      mime: f.mime,
      size: f.size.toInt(),
      risk: _risk(f.risk),
    ),
  );

  @override
  Future<Uint8List?> attachmentThumb(AttachedFile file) =>
      engine.attachmentThumb(
        accountId: file.row.accountId,
        mailbox: file.row.mailbox,
        uid: file.row.uid,
        partId: file.file.part,
      );

  @override
  Future<int?> attachmentPages(AttachedFile file) => preview.attachmentPages(
    accountId: file.row.accountId,
    mailbox: file.row.mailbox,
    uid: file.row.uid,
    partId: file.file.part,
  );

  @override
  Future<Uint8List?> attachmentPage(AttachedFile file, int index, int width) =>
      preview.attachmentPage(
        accountId: file.row.accountId,
        mailbox: file.row.mailbox,
        uid: file.row.uid,
        partId: file.file.part,
        index: index,
        width: width,
      );

  @override
  Future<Uint8List?> attachmentData(AttachedFile file) =>
      preview.attachmentData(
        accountId: file.row.accountId,
        mailbox: file.row.mailbox,
        uid: file.row.uid,
        partId: file.file.part,
      );

  @override
  Future<bool> lockedArchive(String path) => engine.lockedArchive(path: path);

  @override
  Future<String> saveAttachment(MailRow row, MailAttachment attachment) async {
    Future<String> saveIn(Directory folder) => engine.saveAttachment(
      accountId: row.accountId,
      mailbox: row.mailbox,
      uid: row.uid,
      partId: attachment.part,
      name: attachment.name,
      folder: folder.path,
    );
    if (!PhoneFiles.android) return saveIn(await _downloads());
    final staged = await saveIn(await _staging());
    if (await PhoneFiles.toDownloads(staged) case final moved?) return moved;
    // Android before 10 has no shared Downloads for apps: the app's own,
    // fetched again there so the name stays one no other file has.
    await File(staged).delete();
    return saveIn(await _downloads());
  }

  @override
  Future<String> saveText(String name, String text) =>
      saveFile(name, Uint8List.fromList(utf8.encode(text)));

  @override
  Future<String> saveFile(String name, Uint8List data) async {
    Future<String> saveIn(Directory folder) async {
      final dot = name.lastIndexOf('.');
      final stem = dot < 0 ? name : name.substring(0, dot);
      final ext = dot < 0 ? '' : name.substring(dot);
      var file = File('${folder.path}/$name');
      for (var n = 2; await file.exists(); n++) {
        file = File('${folder.path}/$stem ($n)$ext');
      }
      await file.writeAsBytes(data, flush: true);
      return file.path;
    }

    if (!PhoneFiles.android) return saveIn(await _downloads());
    final staged = await saveIn(await _staging());
    if (await PhoneFiles.toDownloads(staged) case final moved?) return moved;
    await File(staged).delete();
    return saveIn(await _downloads());
  }
}

/// Where Android files wait to be moved into Downloads.
Future<Directory> _staging() async {
  final folder = Directory('${(await getTemporaryDirectory()).path}/saving');
  await folder.create(recursive: true);
  return folder;
}

/// Downloads, else the app's documents where there is none.
Future<Directory> _downloads() async {
  Directory? downloads;
  try {
    downloads = await getDownloadsDirectory();
  } on UnsupportedError {
    downloads = null;
  }
  final folder = downloads ?? await getApplicationDocumentsDirectory();
  await folder.create(recursive: true);
  return folder;
}
