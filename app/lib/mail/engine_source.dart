import 'dart:async';

import '../notify/android_background.dart';
import 'account_colors.dart';
import 'android_passwords.dart';

import 'dart:convert';
import 'dart:io';
import 'dart:ui' show AppLifecycleState;

import 'package:flutter/foundation.dart';
import 'package:flutter/painting.dart' show Color;
import 'package:flutter/scheduler.dart' show SchedulerBinding;
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart' show Int64List;

import 'package:path_provider/path_provider.dart';
import 'package:url_launcher/url_launcher.dart';

import '../engine/api/calendars.dart' as cal;
import '../engine/api/contacts.dart' as ab;
import '../engine/api/engine.dart' as engine;
import '../engine/api/feedback.dart' as fb;
import '../engine/api/preview.dart' as preview;
import '../engine/api/accounts.dart' as acc;
import '../engine/api/away.dart' as away;
import '../engine/api/groups.dart' as grp;
import '../engine/api/labels.dart' as lbl;
import '../engine/api/search.dart' as srch;
import '../engine/api/mailbox.dart' as mbx;
import '../engine/api/oauth.dart' as oauth;
import '../engine/api/outside.dart' as outside;
import '../engine/api/reply.dart' as rep;
import '../engine/api/storage.dart' as store;
import '../engine/api/sync.dart' as sync;
import '../engine/api/templates.dart' as tpl;
import 'apple_sign_in.dart';
import 'device_kind.dart';
import 'contact_photos.dart';
import 'engine_compose.dart';
import 'engine_transfer.dart';
import 'mail_source.dart';
import 'recipient_suggestions.dart';
import 'resubscribe.dart';
import 'on_device_model.dart';
import 'outbox_retry.dart';
import 'phone_files.dart';

part 'engine_source/accounts.dart';
part 'engine_source/actions.dart';
part 'engine_source/away.dart';
part 'engine_source/calendars.dart';
part 'engine_source/contacts.dart';
part 'engine_source/convert.dart';
part 'engine_source/devices.dart';
part 'engine_source/drafts.dart';
part 'engine_source/eml.dart';
part 'engine_source/files.dart';
part 'engine_source/folders.dart';
part 'engine_source/groups.dart';
part 'engine_source/labels.dart';
part 'engine_source/lists.dart';
part 'engine_source/newsletters.dart';
part 'engine_source/notifications.dart';
part 'engine_source/oauth.dart';
part 'engine_source/reading.dart';
part 'engine_source/reports.dart';
part 'engine_source/search.dart';
part 'engine_source/senders.dart';
part 'engine_source/sending.dart';
part 'engine_source/settings.dart';
part 'engine_source/state.dart';
part 'engine_source/storage.dart';
part 'engine_source/sync.dart';
part 'engine_source/templates.dart';
part 'engine_source/vault.dart';

/// The real thing: mail from the Rust engine.
class EngineMailSource extends MailSource
    with
        EngineCompose,
        EngineTransfer,
        _EngineState,
        _EngineSync,
        _EngineAccounts,
        _EngineOAuth,
        _EngineDevices,
        _EngineSettings,
        _EngineNotifications,
        _EngineLists,
        _EngineActions,
        _EngineFolders,
        _EngineLabels,
        _EngineStorage,
        _EngineNewsletters,
        _EngineVault,
        _EngineFiles,
        _EngineSearch,
        _EngineReading,
        _EngineEml,
        _EngineSenders,
        _EngineCalendars,
        _EngineContacts,
        _EngineAway,
        _EngineGroups,
        _EngineTemplates,
        _EngineDrafts,
        _EngineSending,
        _EngineReports {
  EngineMailSource() {
    away.setAwayTimezone(
      utcOffsetMinutes: DateTime.now().timeZoneOffset.inMinutes,
    );
    _reloadAccounts();
    _readFeatures();
  }

  @override
  Future<MailEnvelope?> envelope(MailRow row) async {
    try {
      final e = await rep.messageEnvelope(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      );
      return envelopeOf(e);
    } catch (_) {
      // Mail kept before its headers were read, with the server out of
      // reach: Reply goes to the sender, as before.
      return null;
    }
  }

  /// The engine's envelope as the app keeps it.
  @visibleForTesting
  static MailEnvelope envelopeOf(rep.MessageEnvelope e) => MailEnvelope(
    to: [for (final a in e.to) MailPerson(a.name, a.email, you: a.you)],
    cc: [for (final a in e.cc) MailPerson(a.name, a.email, you: a.you)],
    bccYou: e.bccYou,
    replyTo: e.replyTo,
    replyAllTo: e.replyAllTo,
    replyAllCc: e.replyAllCc,
    listPost: e.listPost,
    muted: e.muted,
    replyAllReview: e.replyAllReview,
  );

  @override
  void dispose() {
    _disposed = true;
    _progressTimer?.cancel();
    _progressTimer = null;
    _outboxRetry.dispose();
    _roundTimer?.cancel();
    _pairTimer?.cancel();
    _askTimer?.cancel();
    _dirtyTimer?.cancel();
    _retryIdentityTimer?.cancel();
    _inviteRoundTimer?.cancel();
    _dirtyWatch?.cancel();
    _pairAsks.dispose();
    _sync.cancel();
    _dropped.close();
    _changes.close();
    _notices.close();
    _status.dispose();
  }
}
