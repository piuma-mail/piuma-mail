import 'dart:async';

import 'package:flutter/foundation.dart';

import '../design/look.dart' show Appearance;
import '../lock/app_lock.dart';
import 'phone_files.dart';

/// Mail to and from other mail apps, and settings in a file: what
/// Settings › Import and export, a folder's "Export folder…" and the
/// selection's Export do. The defaults pretend, for the demo and tests;
/// the engine's source does it for real (`engine_transfer.dart`).

/// What an export writes.
enum MailFileFormat {
  /// One `.mbox` file, as Thunderbird, Apple Mail and Gmail use.
  mbox,

  /// A ZIP holding one `.eml` file per message.
  emlZip,
}

/// Why a message, or a file, was left out.
enum TransferSkip {
  notMail,
  tooLarge,
  notDownloaded,
  gone,
  notAFile,
  unreadable,
  refused,
}

@immutable
class TransferSkipped {
  const TransferSkipped(this.item, this.kind, [this.detail = '']);

  /// A file name, `name.mbox #12`, or a message's subject.
  final String item;
  final TransferSkip kind;

  /// What the server said, for [TransferSkip.refused].
  final String detail;
}

/// How a finished import or export went.
@immutable
class TransferResult {
  const TransferResult({
    required this.export,
    this.done = 0,
    this.rebuilt = 0,
    this.duplicates = 0,
    this.skipped = const [],
    this.skippedCount = 0,
    this.cancelled = false,
    this.offline = false,
    this.error,
    this.path,
    this.busy = false,
  });

  /// An export (else an import).
  final bool export;

  /// Messages exported, or imported.
  final int done;

  /// Exported from the local copy, without attachments: the server could
  /// not be reached.
  final int rebuilt;

  /// Imported messages the folder already had.
  final int duplicates;

  /// The first ones left out; [skippedCount] counts them all.
  final List<TransferSkipped> skipped;
  final int skippedCount;
  final bool cancelled;

  /// A server could not be reached: only downloaded mail was exported.
  final bool offline;

  /// Why it stopped, or could not start.
  final String? error;

  /// Where an export was written.
  final String? path;

  /// It did not start: another import or export is running.
  final bool busy;
}

/// What a running import or export says: how far it is, then once how
/// it ended.
@immutable
class TransferUpdate {
  const TransferUpdate({this.fraction = 0, this.messages = 0, this.result});

  /// 0 to 1.
  final double fraction;

  /// Messages handled so far.
  final int messages;
  final TransferResult? result;
}

/// An import or export under way, or just ended. The source keeps it,
/// not the page that started it: leaving the page neither stops it nor
/// loses its end (a phone's file still moves into Downloads, a folder
/// still refreshes), and coming back shows it again.
class TransferJob extends ChangeNotifier {
  TransferJob._(this.title, this.export);

  final String title;
  final bool export;

  /// 0 to 1.
  double fraction = 0;

  /// Messages handled so far.
  int messages = 0;

  /// How it ended; null while it runs.
  TransferResult? result;

  /// Cancel was pressed: it stops between two messages.
  bool stopping = false;

  bool get running => result == null;

  void _stop() {
    stopping = true;
    notifyListeners();
  }

  void _update(double fraction, int messages, TransferResult? result) {
    this.fraction = fraction;
    this.messages = messages;
    this.result = result;
    notifyListeners();
  }
}

/// An account from a settings file: it fills the add-account form, and
/// the password is asked for there.
@immutable
class AccountPreset {
  const AccountPreset({
    required this.email,
    this.name = '',
    this.senderName = '',
    this.color = '',
    this.jmap = false,
    this.username = '',
    this.imapHost = '',
    this.imapPort = 993,
    this.imapStartTls = false,
    this.smtpHost = '',
    this.smtpPort = 465,
    this.smtpStartTls = false,
    this.jmapUrl = '',
    this.added = false,
  });

  final String email;
  final String name;
  final String senderName;

  /// `#RRGGBB`, or empty.
  final String color;
  final bool jmap;
  final String username;
  final String imapHost;
  final int imapPort;
  final bool imapStartTls;
  final String smtpHost;
  final int smtpPort;
  final bool smtpStartTls;
  final String jmapUrl;

  /// This device has an account with this address already.
  final bool added;
}

/// What a settings file holds.
@immutable
class SettingsFileSummary {
  const SettingsFileSummary({
    this.accounts = const [],
    this.signatures = 0,
    this.appearance = false,
  });

  final List<AccountPreset> accounts;
  final int signatures;
  final bool appearance;
}

/// What applying a settings file did.
@immutable
class SettingsApplied {
  const SettingsApplied({
    this.signaturesAdded = 0,
    this.signaturesWaiting = 0,
    this.groupsAdded = 0,
    this.groupsWaiting = 0,
    this.templatesAdded = 0,
    this.labelsAdded = 0,
    this.appearance,
  });

  final int signaturesAdded;

  /// Of accounts not added yet: applying again once they are brings them.
  final int signaturesWaiting;
  final int groupsAdded;

  /// Groups still waiting for accounts not added yet.
  final int groupsWaiting;
  final int templatesAdded;
  final int labelsAdded;

  /// The appearance now kept, read back after the file's was applied;
  /// null when the file had none or it was not applied.
  final Appearance? appearance;
}

/// Why a settings file was not read.
enum SettingsFileProblem { notSettings, newer }

class SettingsFileException implements Exception {
  const SettingsFileException(this.problem);
  final SettingsFileProblem problem;
}

/// The import and export a source offers. The defaults pretend, in
/// memory: a few steps of progress, then a summary.
mixin TransferExtras {
  bool _cancelled = false;
  TransferJob? _job;

  /// Where a written file settles: on Android it moves into Downloads (a
  /// content:// address comes back); on iOS it opens the Share Sheet
  /// immediately (returning `''` once delivered, or `null` if dismissed or
  /// if App Lock is active so the native sheet never covers the lock screen);
  /// elsewhere it stays. Tests replace it.
  static Future<String?> Function(String path) settle = (path) async {
    if (PhoneFiles.ios) {
      if (AppLock.lockedNow) return null;
      return await PhoneFiles.share(path) ? '' : null;
    }
    return await PhoneFiles.toDownloads(path) ?? path;
  };

  /// The import or export under way, or the last one until
  /// [forgetTransfer]: what Settings › Import and export shows.
  TransferJob? get currentTransfer => _job;

  /// Follows [updates] here, whatever page started it, and gives the job
  /// to show. A finished export's file settles (see [settle]) before the
  /// job ends; [onResult] hears the end. While another job runs, or its
  /// file still settles, the new one never starts: [updates] is not
  /// listened to, and the job ends at once, busy, without becoming
  /// [currentTransfer].
  TransferJob track(
    String title,
    bool export,
    Stream<TransferUpdate> updates, {
    void Function(TransferResult result)? onResult,
  }) {
    final job = TransferJob._(title, export);
    if (_job?.running ?? false) {
      final end = TransferResult(export: export, busy: true);
      job._update(0, 0, end);
      if (onResult != null) Future.microtask(() => onResult(end));
      return job;
    }
    _job = job;
    () async {
      TransferResult? end;
      try {
        await for (final u in updates) {
          var r = u.result;
          if (r != null) r = await _settled(r);
          job._update(u.fraction, u.messages, r);
          if (r != null) {
            end = r;
            break;
          }
        }
      } catch (e) {
        end = TransferResult(export: export, error: '$e');
        job._update(job.fraction, job.messages, end);
      }
      if (end == null) {
        end = TransferResult(export: export, cancelled: true);
        job._update(job.fraction, job.messages, end);
      }
      onResult?.call(end);
    }();
    return job;
  }

  /// A finished export whose file was written moves it into place.
  Future<TransferResult> _settled(TransferResult r) async {
    final path = r.path;
    if (!r.export ||
        path == null ||
        r.cancelled ||
        r.error != null ||
        r.done == 0) {
      return r;
    }
    try {
      final moved = await settle(path);
      if (moved == null) {
        return TransferResult(export: r.export, cancelled: true);
      }
      return TransferResult(
        export: r.export,
        done: r.done,
        rebuilt: r.rebuilt,
        skipped: r.skipped,
        skippedCount: r.skippedCount,
        offline: r.offline,
        path: moved.isEmpty ? null : moved,
      );
    } catch (e) {
      if (PhoneFiles.ios) {
        return TransferResult(export: r.export, error: '$e');
      }
      return r;
    }
  }

  /// Asks [job] to stop between two messages: only the one under way,
  /// never another the engine may be running.
  void stopTransfer(TransferJob job) {
    if (!identical(_job, job) || !job.running || job.stopping) return;
    job._stop();
    cancelTransfer();
  }

  /// The person closed a finished job's summary: it is not shown again.
  void forgetTransfer(TransferJob job) {
    if (identical(_job, job) && !job.running) _job = null;
  }

  /// Each step the pretend jobs take.
  @visibleForTesting
  static Duration demoStep = const Duration(milliseconds: 400);

  Stream<TransferUpdate> _pretend(TransferResult Function(bool) end) async* {
    _cancelled = false;
    const steps = 5;
    for (var i = 1; i <= steps; i++) {
      await Future<void>.delayed(demoStep);
      if (_cancelled) {
        yield TransferUpdate(result: end(true));
        return;
      }
      yield TransferUpdate(fraction: i / steps, messages: i * 248);
    }
    yield TransferUpdate(fraction: 1, messages: 1240, result: end(false));
  }

  /// Exports a folder into [path].
  Stream<TransferUpdate> exportFolder(
    int accountId,
    String mailbox,
    MailFileFormat format,
    String path,
  ) => _pretend(
    (cancelled) => TransferResult(
      export: true,
      done: cancelled ? 0 : 1238,
      skipped: const [
        TransferSkipped('Quarterly report', TransferSkip.notDownloaded),
        TransferSkipped('Photos from Sunday', TransferSkip.notDownloaded),
      ],
      skippedCount: 2,
      rebuilt: 12,
      offline: true,
      cancelled: cancelled,
      path: path,
    ),
  );

  /// Exports chosen messages (account, folder, uid) into [path].
  Stream<TransferUpdate> exportMessages(
    List<({int accountId, String mailbox, int uid})> messages,
    MailFileFormat format,
    String path,
  ) => _pretend(
    (cancelled) => TransferResult(
      export: true,
      done: cancelled ? 0 : messages.length,
      cancelled: cancelled,
      path: path,
    ),
  );

  /// How many messages a folder export writes.
  int exportFolderSize(int accountId, String mailbox) => 1240;

  /// Imports `.eml` and `.mbox` files into a folder.
  Stream<TransferUpdate> importMail(
    int accountId,
    String mailbox,
    List<String> paths,
  ) => _pretend(
    (cancelled) => TransferResult(
      export: false,
      done: cancelled ? 0 : 1180,
      duplicates: 57,
      skipped: const [
        TransferSkipped('Takeout.mbox #214', TransferSkip.notMail),
        TransferSkipped('Takeout.mbox #988', TransferSkip.tooLarge),
        TransferSkipped('scan.eml', TransferSkip.refused, 'Message too big'),
      ],
      skippedCount: 3,
      cancelled: cancelled,
    ),
  );

  /// Stops the running import or export between two messages.
  void cancelTransfer() => _cancelled = true;

  /// An import or export is running (one started from a page since left).
  bool get transferRunning => false;

  /// Writes the settings file (no passwords) at [path].
  Future<void> exportSettings(String path) async {}

  /// What the settings file at [path] holds. Throws
  /// [SettingsFileException].
  Future<SettingsFileSummary> readSettingsFile(String path) async =>
      const SettingsFileSummary(
        accounts: [
          AccountPreset(
            email: 'matteo@studio.example',
            name: 'Studio',
            imapHost: 'imap.studio.example',
            smtpHost: 'smtp.studio.example',
            added: true,
          ),
          AccountPreset(
            email: 'matteo@fastmail.example',
            name: 'Personal',
            jmap: true,
            jmapUrl: 'https://api.fastmail.example/jmap/session',
          ),
        ],
        signatures: 2,
        appearance: true,
      );

  /// Applies the file's signatures and, with [appearance], its look.
  Future<SettingsApplied> applySettingsFile(
    String path, {
    required bool appearance,
  }) async => const SettingsApplied(signaturesAdded: 1, signaturesWaiting: 1);
}
