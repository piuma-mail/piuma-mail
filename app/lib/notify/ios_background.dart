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

/// Per-run cancellation token so an OS expiration or Dart timeout stops the
/// active background refresh loop without affecting a later run.
class _RunToken {
  bool cancelled = false;

  void cancel() => cancelled = true;
}

/// iOS `BGAppRefreshTask` bridge (`AppDelegate.swift`, over `piuma/bg_sync`):
/// delivers waiting outbox mail, checks each account's inbox for newly arrived
/// messages, passes returned notices through quiet hours and [notifier],
/// refreshes the unread badge, and stops cleanly on OS expiration or timeout.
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
    try {
      await () async {
        final arrived = <MailNotice>[];
        for (final a in accounts) {
          if (token.cancelled) return;
          try {
            final notices = await checkOne(a.id);
            if (token.cancelled) return;
            arrived.addAll(notices);
          } catch (_) {
            // One account failing never stops the rest.
          }
        }
        if (token.cancelled) return;
        final l = localizations();
        if (arrived.isNotEmpty) {
          await _deliverNotices(
            source,
            arrived,
            token: token,
            now: weekMinute(clock()),
            l: l,
          );
        }
        if (token.cancelled) return;
        if (source is EngineMailSource) {
          source.changedElsewhere();
        }
        try {
          final unread = await source.inboxUnread();
          if (token.cancelled) return;
          await UnreadBadge.show(
            unread,
            title: l.badgeTitle(unread),
            label: l.badgeUnread(unread),
            color: PiumaColors.light.accent,
          );
        } catch (_) {
          // Unread count unavailable; leave the badge as-is.
        }
      }().timeout(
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

  static Future<void> _deliverNotices(
    MailSource source,
    List<MailNotice> arrived, {
    required _RunToken token,
    required int now,
    required AppLocalizations l,
  }) async {
    if (source.nativeNotices || token.cancelled) return;
    var shown = arrived;
    try {
      shown = source.quiet(arrived, now);
    } catch (_) {
      // Quiet-hours lookup failed: show the notices as returned.
    }
    if (shown.isEmpty || token.cancelled) return;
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
    if (lockedNoticeTitle case final title?) {
      await notifier.show(
        lockedNotice(title, silent: out.every((n) => n.silent)),
      );
      return;
    }
    for (final n in out) {
      if (token.cancelled) return;
      await notifier.show(n);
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
