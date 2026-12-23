import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:local_auth/local_auth.dart';

import '../engine/api/lock.dart' as engine;
import 'app_lock.dart';

/// The lock's settings in `app-lock.json` next to the database (Android's
/// background service reads the same file: `AppLockFile.kt`), and its
/// secret in the keychain: through the engine, or on Android in the
/// Keystore, as the passwords are.
class FileLockStore implements LockStore {
  FileLockStore(String folder) : _file = File('$folder/app-lock.json');

  final File _file;
  static const _passwords = MethodChannel('mail.piuma/passwords');
  static const _key = 'app-lock';

  bool get _android => Platform.isAndroid;

  /// Null only when the system says there is no file (not found). A file
  /// that is there but empty or damaged still turns the lock on, and any
  /// other failure to read it throws ([AppLock.load] counts that as on
  /// too): `File.exists` would say false for those, turning it off.
  @override
  Future<LockSettings?> loadSettings() async {
    final String text;
    try {
      text = await _file.readAsString();
    } on PathNotFoundException {
      return null;
    }
    return LockSettings.parse(text);
  }

  @override
  Future<void> saveSettings(LockSettings? settings) async {
    if (settings == null) {
      try {
        await _file.delete();
      } on PathNotFoundException {
        // Already gone.
      }
      return;
    }
    // Written aside and moved in, so a crash never leaves half a file.
    final next = File('${_file.path}.new');
    await next.writeAsString(jsonEncode(settings.toJson()), flush: true);
    await next.rename(_file.path);
  }

  @override
  Future<String?> loadSecret() async {
    if (_android) {
      return _passwords.invokeMethod<String>('read', {'key': _key});
    }
    return engine.lockSecretLoad();
  }

  @override
  Future<void> saveSecret(String? secret) async {
    if (_android) {
      if (secret == null) {
        await _passwords.invokeMethod<void>('delete', {'key': _key});
      } else {
        await _passwords.invokeMethod<void>('write', {
          'key': _key,
          'value': secret,
        });
      }
      return;
    }
    if (secret == null) {
      engine.lockSecretForget();
    } else {
      engine.lockSecretSave(value: secret);
    }
  }
}

/// Argon2id in the engine (`core/src/app_lock.rs`).
class EnginePinHasher implements PinHasher {
  const EnginePinHasher();

  @override
  Future<String> hash(String pin) => engine.lockHashPin(pin: pin);

  @override
  Future<bool> verify(String pin, String hash) =>
      engine.lockVerifyPin(pin: pin, kept: hash);
}

/// The `local_auth` plugin: Android's BiometricPrompt with the screen lock
/// as fallback, Windows Hello, Touch ID or Face ID with the passcode, and
/// the Mac's password. Linux has none: the PIN only.
class SystemDeviceUnlock implements DeviceUnlock {
  SystemDeviceUnlock();

  final _auth = LocalAuthentication();

  bool get _supported =>
      Platform.isAndroid ||
      Platform.isIOS ||
      Platform.isMacOS ||
      Platform.isWindows;

  @override
  Future<bool> available() async {
    if (!_supported) return false;
    try {
      return await _auth.isDeviceSupported();
    } on Object {
      return false;
    }
  }

  @override
  Future<bool> authenticate(String reason) async {
    if (!_supported) return false;
    try {
      return await _auth.authenticate(
        localizedReason: reason,
        // The screen lock (PIN, pattern, password) is a way in too.
        biometricOnly: false,
        // Leaving the app cancels it; the lock screen asks again on return.
        persistAcrossBackgrounding: false,
      );
    } on LocalAuthException {
      return false;
    } on PlatformException {
      return false;
    }
  }
}

/// The device's boot clock, which counts through sleep and can't be set:
/// Android's `elapsedRealtime` with the boot count (`MainActivity.kt`),
/// Linux's `CLOCK_BOOTTIME` (`/proc/uptime`) with the kernel's boot id, and
/// on iOS and macOS `CLOCK_MONOTONIC_RAW` with the kernel's boot session
/// (`MainFlutterWindow.swift`).
/// Null elsewhere: the wrong-PIN wait then starts over at each launch.
Future<BootTime?> systemBootClock() async {
  if (Platform.isAndroid) {
    return androidBootTime(
      await LockPlatform._channel.invokeListMethod<Object?>('clock'),
    );
  }
  if (Platform.isLinux) {
    return linuxBootTime(
      await File('/proc/sys/kernel/random/boot_id').readAsString(),
      await File('/proc/uptime').readAsString(),
    );
  }
  if (Platform.isMacOS || Platform.isIOS) return appleBootClock();
  return null;
}

/// Asks the native side's `piuma/boot_clock` channel. Null where nothing
/// answers it (tests, a build without it).
@visibleForTesting
Future<BootTime?> appleBootClock() async {
  const channel = MethodChannel('piuma/boot_clock');
  try {
    return appleBootTime(
      await channel.invokeMapMethod<String, Object?>('clock'),
    );
  } on MissingPluginException {
    return null;
  }
}

/// What `piuma/boot_clock` answers: `bootId`, different after every boot
/// and the same through sleep and clock changes, and `uptimeMs`, the time
/// since then with the time asleep.
@visibleForTesting
BootTime? appleBootTime(Map<String, Object?>? answer) {
  if (answer case {'bootId': final String id, 'uptimeMs': final num ms}
      when id.trim().isNotEmpty && ms >= 0) {
    return BootTime('apple:${id.trim()}', Duration(milliseconds: ms.toInt()));
  }
  return null;
}

/// What `MainActivity.kt` answers: the boot count and `elapsedRealtime`.
/// No boot count (missing, or Android's -1 for unknown) means no clock:
/// two boots would share an id, and a wait kept on one would be read on
/// the other's clock. The wait then starts over in full ([LockSecret.waitAt]).
@visibleForTesting
BootTime? androidBootTime(List<Object?>? answer) {
  if (answer case [final int count, final num ms] when count >= 0 && ms >= 0) {
    return BootTime('android:$count', Duration(milliseconds: ms.toInt()));
  }
  return null;
}

/// The kernel's boot id and `/proc/uptime`'s first number. Null when
/// either can't be read as such.
@visibleForTesting
BootTime? linuxBootTime(String bootId, String uptime) {
  final id = bootId.trim();
  final seconds = double.tryParse(uptime.trim().split(' ').first);
  if (id.isEmpty || seconds == null || !seconds.isFinite || seconds < 0) {
    return null;
  }
  return BootTime(
    'linux:$id',
    Duration(milliseconds: (seconds * 1000).round()),
  );
}

/// What the platform does while the lock is on: Android keeps Piuma out
/// of the recent apps' thumbnails and screenshots (FLAG_SECURE) and
/// cancels the mail notices already shown when it is turned on
/// (`MainActivity.kt`); iOS covers its app switcher snapshot itself (`SceneDelegate.swift`),
/// reading the same file.
abstract final class LockPlatform {
  static const _channel = MethodChannel('mail.piuma/lock');

  static Future<void> changed({required bool on}) async {
    if (!Platform.isAndroid) return;
    try {
      await _channel.invokeMethod<void>('changed', {'on': on});
    } on Object {
      // An older activity: the flag follows at the next start.
    }
  }
}
