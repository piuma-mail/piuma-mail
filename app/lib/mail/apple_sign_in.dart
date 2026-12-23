import 'dart:async';

import 'package:flutter/services.dart';

import 'mail_source.dart';

/// A provider's sign-in page on iOS and macOS, in the system's own sheet
/// (`ASWebAuthenticationSession`): the person's browser with its logins and
/// passkeys, never a web view of the app's own. The system hands the
/// address the page comes back to straight to this app, so the sandboxed
/// Mac app needs no listener on the network.
///
/// The native side answers the `piuma/oauth` channel
/// (`MainFlutterWindow.swift` on the Mac):
/// - `authenticate` `{url, callbackScheme}`: shows the page and answers the
///   whole callback address, or the error `cancelled` when the person
///   closed the sheet or a newer sign-in took its place;
/// - `cancel`: closes the sheet.
class AppleSignIn {
  AppleSignIn({
    required this.deliver,
    required this.cancelEngine,
    this.limit = const Duration(minutes: 5),
  });

  static const channel = MethodChannel('piuma/oauth');

  /// Hands the callback address to the engine, which checks its `state`.
  final void Function(String address) deliver;

  /// Ends the sign-in the engine is waiting with.
  final void Function() cancelEngine;

  /// How long the person has, as the engine gives on other systems
  /// (`SIGN_IN_TIME` in `core/src/oauth.rs`).
  final Duration limit;

  /// The sheet shown last: one closed or replaced must not end the sign-in
  /// that came after it.
  int _last = 0;

  /// Shows [url] and hands its answer to the engine. Throws an
  /// [AddAccountException] when there is none.
  Future<void> open(String url) async {
    final mine = ++_last;
    try {
      final address = await channel
          .invokeMethod<String>('authenticate', {
            'url': url,
            'callbackScheme': callbackScheme(url),
          })
          .timeout(limit);
      if (address == null) {
        throw const AddAccountException(AddAccountError.signInCancelled);
      }
      deliver(address);
    } on Object catch (e) {
      if (mine == _last) {
        if (e is TimeoutException) _closeSheet();
        cancelEngine();
      }
      throw switch (e) {
        AddAccountException() => e,
        TimeoutException() || PlatformException(code: 'cancelled') =>
          const AddAccountException(AddAccountError.signInCancelled),
        // A build whose native side has no sign-in sheet.
        MissingPluginException() => const AddAccountException(
          AddAccountError.signInUnavailable,
        ),
        PlatformException(:final message) => AddAccountException(
          AddAccountError.other,
          message ?? '',
        ),
        _ => const AddAccountException(AddAccountError.other),
      };
    }
  }

  /// Ends the sign-in under way: the sheet closes, and its [open] throws.
  void cancel() {
    _last++;
    cancelEngine();
    _closeSheet();
  }

  void _closeSheet() {
    unawaited(
      channel.invokeMethod<void>('cancel').catchError((Object _) {
        // No sheet to close.
      }),
    );
  }

  /// The scheme the sign-in request [url] asks to come back to: the app's
  /// (`mail.piuma.app`), or the one Google makes from the client ID.
  static String callbackScheme(String url) {
    final redirect = Uri.parse(url).queryParameters['redirect_uri'] ?? '';
    return Uri.parse(redirect).scheme;
  }
}
