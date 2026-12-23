import 'dart:async';
import 'dart:io' show Platform;

import 'package:flutter/foundation.dart' show kIsWeb, visibleForTesting;
import 'package:flutter/services.dart';

import '../engine/api/engine.dart' as engine;
import '../mail/mail_source.dart';

/// iOS `BGAppRefreshTask` bridge (`AppDelegate.swift`, over `piuma/bg_sync`):
/// runs a short bounded sync round when iOS wakes the app in the background,
/// and stops cleanly if iOS fires the expiration handler.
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

  static bool _cancelled = false;

  /// Starts listening for iOS background refresh requests.
  static void start(
    MailSource source, {
    Future<void> Function()? sendOutbox,
    Future<int> Function(int accountId, String mailbox)? syncMailbox,
  }) {
    if (!on) return;
    final flush = sendOutbox ?? engine.sendOutboxNow;
    final syncOne =
        syncMailbox ??
        (int id, String mailbox) =>
            engine.syncMailboxNow(accountId: id, mailbox: mailbox);
    channel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'cancel':
          _cancelled = true;
          return null;
        case 'refresh':
          return _refresh(source, flush: flush, syncOne: syncOne);
      }
      return null;
    });
  }

  static Future<bool> _refresh(
    MailSource source, {
    required Future<void> Function() flush,
    required Future<int> Function(int accountId, String mailbox) syncOne,
  }) async {
    _cancelled = false;
    final accounts = source.accounts;
    try {
      await () async {
        try {
          await flush();
        } catch (_) {
          // Offline or empty outbox: still try inbox sync.
        }
        for (final a in accounts) {
          if (_cancelled) return;
          try {
            await syncOne(a.id, 'INBOX');
          } catch (_) {
            // One account failing never stops the rest.
          }
        }
      }().timeout(limit);
      return !_cancelled;
    } on TimeoutException {
      return false;
    }
  }

  @visibleForTesting
  static void stop() {
    _cancelled = false;
    channel.setMethodCallHandler(null);
  }
}
