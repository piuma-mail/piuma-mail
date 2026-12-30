import 'dart:async';

import 'package:flutter/widgets.dart' show AppLifecycleState;
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart' show Int64List;
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/engine/api/engine.dart' as engine;
import 'package:piuma_mail/engine/api/sync.dart' as sync;
import 'package:piuma_mail/engine/frb_generated.dart';
import 'package:piuma_mail/mail/engine_source.dart';

/// An engine whose space loses a device elsewhere: the next round brings
/// the new list and, as no account or setting changed, says `took: false`.
class _Api implements RustLibApi {
  final _events = StreamController<engine.SyncEvent>.broadcast();
  var inSpace = ['MacBook', 'WORKSTATION'];
  late var known = [...inSpace];
  int rounds = 0;

  @override
  void crateApiAwaySetAwayTimezone({required int utcOffsetMinutes}) {}
  @override
  List<engine.AccountInfo> crateApiEngineAccounts() => [];
  @override
  engine.FeatureSettings crateApiEngineFeatureSettings() =>
      const engine.FeatureSettings(
        newsletters: false,
        vault: false,
        attachments: false,
        inShort: false,
        translate: false,
        foundDates: false,
      );
  @override
  Stream<engine.SyncEvent> crateApiEngineStartSync() => _events.stream;
  @override
  Future<String?> crateApiSyncSyncIdentity({
    required String name,
    required String kind,
  }) async => null;
  @override
  Future<bool> crateApiSyncSyncDirty() async => false;
  @override
  Future<List<sync.PairAsk>> crateApiSyncSyncRequests() async => [];
  @override
  Future<sync.SyncRound> crateApiSyncSyncNow() async {
    rounds++;
    known = [...inSpace];
    return sync.SyncRound(
      took: false,
      unlinked: false,
      requests: const [],
      keep: const [],
      removed: Int64List(0),
      held: const [],
      rollback: false,
      outdated: false,
      unverified: false,
      conflict: false,
      identityLost: false,
      clockSkew: false,
    );
  }

  @override
  sync.SyncInfo crateApiSyncSyncInfo() => sync.SyncInfo(
    home: 'info@example.org',
    devices: [
      for (final name in known)
        sync.SyncDevice(
          id: name,
          name: name,
          kind: 'laptop',
          lastSeen: 0,
          thisDevice: name == 'MacBook',
        ),
    ],
    rollback: false,
    outdated: false,
    held: const [],
    recoveryChanged: false,
    unverified: false,
    conflict: const [],
    exposed: const [],
    exposedDevice: '',
    homeMissing: false,
    identityLost: false,
    clockSkew: false,
    keychainUnavailable: false,
  );

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  testWidgets('Devices & sync follows a device unlinked elsewhere', (
    tester,
  ) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    final api = _Api();
    RustLib.initMock(api: api);
    final source = EngineMailSource();
    var shown = <String>[];
    void read() {
      shown = [for (final d in source.syncState().devices) d.name];
    }

    final watch = source.changes.listen((_) => read());
    await tester.runAsync(() async {
      source.startSync();
      while (api.rounds == 0) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      await Future<void>.delayed(const Duration(milliseconds: 50));
    });
    read();
    expect(shown, ['MacBook', 'WORKSTATION']);

    // Opening the page looks at the space right away.
    api.inSpace = ['MacBook'];
    source.watchSyncPage(true);
    await tester.pump();
    await tester.pump();
    expect(shown, ['MacBook']);

    // And it keeps looking while it stays open.
    api.inSpace = ['MacBook', 'Pixel'];
    await tester.pump(const Duration(seconds: 45));
    expect(shown, ['MacBook']);
    await tester.pump(const Duration(seconds: 15));
    await tester.pump();
    expect(shown, ['MacBook', 'Pixel']);

    // Closed, it goes back to the quiet round.
    source.watchSyncPage(false);
    final before = api.rounds;
    await tester.pump(const Duration(minutes: 2));
    expect(api.rounds, before);

    await tester.runAsync(watch.cancel);
    source.dispose();
  });
}
