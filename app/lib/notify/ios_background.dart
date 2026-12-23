import 'dart:async';
import 'dart:io' show Platform;
import 'dart:ui' show PlatformDispatcher;

import 'package:flutter/foundation.dart' show kIsWeb, visibleForTesting;
import 'package:flutter/services.dart';

import '../design/look.dart' show appLocale;
import '../design/tokens.g.dart' show PiumaColors;
import '../engine/api/engine.dart' as engine;
import '../l10n/app_localizations.dart';
import '../mail/engine_source.dart' show EngineMailSource;
import '../mail/mail_source.dart';
import '../widgets/bidi.dart' show isolate, safeBidi;
import 'notifier.dart';
import 'unread_badge.dart';

/// Per-run cancellation token so an OS expiration or Dart timeout returns
/// promptly from `_refresh` and avoids starting new work without affecting a
/// later run.
class _RunToken {
  bool cancelled = false;
  final _cancelled = Completer<void>();

  Future<void> get onCancel => _cancelled.future;

  void cancel() {
    if (cancelled) return;
    cancelled = true;
    _cancelled.complete();
  }
}

/// iOS `BGAppRefreshTask` bridge (`AppDelegate.swift`, over `piuma/bg_sync`):
/// checks each account concurrently (delivering waiting outbox mail and
/// syncing INBOX), delivers each account's notices through quiet hours and
/// [notifier] as soon as it finishes, refreshes the unread badge, and returns
/// cleanly on OS expiration or timeout.
class IosBackground {
  IosBackground._();

  static const channel = MethodChannel('piuma/bg_sync');

  /// Tests set it to talk to a pretend iOS background task.
  @visibleForTesting
  static bool? debugIos;

  static bool get on => debugIos ?? (!kIsWeb && Platform.isIOS);

  /// Maximum time one background refresh round is allowed to run before
  /// returning to iOS (well under iOS's 30 s budget).
  @visibleForTesting
  static Duration limit = const Duration(seconds: 20);

  static _RunToken? _active;

  /// Starts listening for iOS background refresh requests.
  static void start(
    MailSource source, {
    Future<List<MailNotice>> Function(int accountId)? checkAccount,
    DateTime Function()? now,
    AppLocalizations Function()? localizations,
  }) {
    if (!on) return;
    final checkOne = checkAccount ?? _checkEngineAccount;
    final clock = now ?? DateTime.now;
    final l10n = localizations ?? _resolveLocalizations;
    channel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'cancel':
          _active?.cancel();
          return null;
        case 'refresh':
          return _refresh(
            source,
            checkOne: checkOne,
            clock: clock,
            localizations: l10n,
          );
      }
      return null;
    });
  }

  static Future<List<MailNotice>> _checkEngineAccount(int accountId) async {
    final raw = await engine.backgroundCheckAccount(accountId: accountId);
    return [for (final n in raw) _fromEngine(n)];
  }

  static Future<bool> _refresh(
    MailSource source, {
    required Future<List<MailNotice>> Function(int accountId) checkOne,
    required DateTime Function() clock,
    required AppLocalizations Function() localizations,
  }) async {
    _active?.cancel();
    final token = _RunToken();
    _active = token;
    final accounts = source.accounts;
    final l = localizations();

    Future<void> runAccount(MailAccount account) async {
      if (token.cancelled) return;
      List<MailNotice> notices;
      try {
        notices = await checkOne(account.id);
      } catch (_) {
        // One account failing never stops the rest.
        return;
      }
      // Once checkOne has fetched and stored new messages in SQLite, always
      // deliver its notices and refresh the badge even if the overall task
      // was cancelled or timed out meanwhile, so newly synced mail is never
      // silently dropped.
      if (notices.isNotEmpty) {
        await _deliverNotices(source, notices, now: weekMinute(clock()), l: l);
      }
      if (source is EngineMailSource) {
        source.changedElsewhere();
      }
      await _refreshBadge(source, l);
    }

    try {
      if (accounts.isEmpty) {
        if (!token.cancelled) {
          await _refreshBadge(source, l);
        }
        return !token.cancelled;
      }
      final all = Future.wait<void>([for (final a in accounts) runAccount(a)]);
      unawaited(all);
      await Future.any<void>([all, token.onCancel]).timeout(
        limit,
        onTimeout: () {
          token.cancel();
          throw TimeoutException('iOS background refresh timed out', limit);
        },
      );
      return !token.cancelled;
    } on TimeoutException {
      token.cancel();
      return false;
    } finally {
      if (identical(_active, token)) _active = null;
    }
  }

  static Future<void> _refreshBadge(
    MailSource source,
    AppLocalizations l,
  ) async {
    try {
      final unread = await source.inboxUnread();
      await UnreadBadge.show(
        unread,
        title: l.badgeTitle(unread),
        label: l.badgeUnread(unread),
        color: PiumaColors.light.accent,
      );
    } catch (_) {
      // Unread count unavailable; leave the badge as-is.
    }
  }

  static Future<void> _deliverNotices(
    MailSource source,
    List<MailNotice> arrived, {
    required int now,
    required AppLocalizations l,
  }) async {
    if (source.nativeNotices) return;
    var shown = arrived;
    try {
      shown = source.quiet(arrived, now);
    } catch (_) {
      // Quiet-hours lookup failed: show the notices as returned.
    }
    if (shown.isEmpty) return;
    final out = <SystemNotice>[
      for (final n in shown)
        SystemNotice(
          id:
              Object.hash(n.accountId, n.senderEmail.toLowerCase()) &
              0x7fffffff,
          title: n.count > 1
              ? l.noticeTitleMany(isolate(n.sender), n.count)
              : safeBidi(n.sender),
          subject: safeBidi(n.subject),
          preview: safeBidi(n.preview),
          payload: '${n.accountId}\n${n.mailbox}\n${n.uid}',
          silent: n.silent,
          buttons: n.count == 1,
        ),
    ];
    try {
      if (lockedNoticeTitle case final title?) {
        await notifier.show(
          lockedNotice(title, silent: out.every((n) => n.silent)),
        );
        return;
      }
      for (final n in out) {
        await notifier.show(n);
      }
    } catch (_) {
      // Never let a notification delivery error crash a background check.
    }
  }

  static AppLocalizations _resolveLocalizations() {
    String? picked;
    try {
      picked = engine.appearanceSettings().language;
    } catch (_) {}
    return lookupAppLocalizations(
      appLocale(picked, PlatformDispatcher.instance.locales),
    );
  }

  static MailNotice _fromEngine(engine.MailNotice n) => MailNotice(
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
      final a? => AwayNotice(
        emails: a.emails,
        people: a.people,
        names: a.names,
      ),
      null => null,
    },
    noReply: switch (n.noReply) {
      final r? => NoReplyNotice(sentDaysAgo: r.sentDaysAgo),
      null => null,
    },
  );

  @visibleForTesting
  static void stop() {
    _active?.cancel();
    _active = null;
    channel.setMethodCallHandler(null);
  }
}
