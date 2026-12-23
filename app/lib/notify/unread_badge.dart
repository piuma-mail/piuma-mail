import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// How many emails are unread, where the system shows it: the app icon's
/// badge on iOS and the Dock on macOS, an overlay on the taskbar button on
/// Windows, the window's title on Linux ("Piuma Mail (3)"). On Android the
/// notifications carry it (`AndroidNotificationDetails.number`), for
/// launchers that show a count. A platform without the channel (tests, the
/// web) ignores it.
class UnreadBadge {
  UnreadBadge._();

  static const channel = MethodChannel('piuma/badge');

  /// The last count shown, for the notifications.
  static int count = 0;

  /// The last count requested (or shown); cleared on failure if still latest
  /// so a failed call before permission is retried, while a `3 -> 5 -> 3`
  /// sequence during an in-flight `5` still sends the final `3`.
  static int? _requested;
  static int _gen = 0;

  /// Shows [count]: [title] for the window, [label] for screen readers,
  /// [color] for the badge (the theme's accent).
  static Future<void> show(
    int count, {
    required String title,
    required String label,
    required Color color,
  }) async {
    UnreadBadge.count = count;
    if (_requested == count) return;
    _requested = count;
    final gen = ++_gen;
    try {
      await channel.invokeMethod<void>('set', {
        'count': count,
        'title': title,
        'label': label,
        'color': color.toARGB32(),
      });
    } on MissingPluginException {
      // No badge here.
      if (_gen == gen) _requested = null;
    } on PlatformException catch (e) {
      if (_gen == gen) _requested = null;
      debugPrint('unread badge: ${e.message}');
    }
  }

  /// Forgets what was shown, for tests.
  @visibleForTesting
  static void reset() {
    _requested = null;
    _gen = 0;
    count = 0;
  }
}
