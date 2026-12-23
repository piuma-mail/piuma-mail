import 'dart:async';

/// Tries the outbox again while something waits in it, for when no new
/// mail wakes the account's watcher: one try at a time, each after a longer
/// pause than the last. A try that fails is only followed by the next.
class OutboxRetry {
  OutboxRetry({
    required this.waiting,
    required this.send,
    this.first = const Duration(minutes: 1),
    this.most = const Duration(minutes: 10),
  });

  /// Whether anything still waits to go.
  final Future<bool> Function() waiting;

  /// Sends what waits.
  final Future<void> Function() send;

  /// The first pause, doubled after each try up to [most].
  final Duration first, most;

  Timer? _timer;
  late Duration _pause = first;
  bool _trying = false, _again = false, _disposed = false;

  /// Something was just left waiting: the pauses start over.
  void start() {
    if (_disposed) return;
    if (_trying) {
      _again = true;
      return;
    }
    // A try already due in the first pause isn't put off.
    if (_timer != null && _pause == first) return;
    _plan(first);
  }

  void dispose() {
    _disposed = true;
    _timer?.cancel();
    _timer = null;
  }

  void _plan(Duration pause) {
    _timer?.cancel();
    _pause = pause;
    _timer = Timer(pause, _try);
  }

  Future<void> _try() async {
    _timer = null;
    _trying = true;
    var more = true;
    try {
      more = await waiting();
      if (more && !_disposed) await send();
    } catch (_) {
      // The database or the keychain didn't answer: the next try may.
    } finally {
      _trying = false;
    }
    if (_disposed) return;
    if (_again) {
      _again = false;
      _plan(first);
    } else if (more) {
      final next = _pause * 2;
      _plan(next < most ? next : most);
    }
  }
}
