part of '../engine_source.dart';

/// Which features are on, how lists look, and the desktop app's settings.
mixin _EngineSettings on _EngineState {
  FeatureSettings _readFeatures() {
    try {
      final s = engine.featureSettings();
      return features.value = FeatureSettings(
        newsletters: s.newsletters,
        vault: s.vault,
        attachments: s.attachments,
        inShort: s.inShort,
        translate: s.translate,
        foundDates: s.foundDates,
      );
    } on engine.EngineError {
      return features.value;
    }
  }

  @override
  Future<FeatureSettings> featureSettings() async => _readFeatures();

  @override
  Future<void> setFeatureSettings(FeatureSettings settings) async {
    final s = settings;
    await engine.setFeatureSettings(
      settings: engine.FeatureSettings(
        newsletters: s.newsletters,
        vault: s.vault,
        attachments: s.attachments,
        inShort: s.inShort,
        translate: s.translate,
        foundDates: s.foundDates,
      ),
    );
    features.value = s;
    // Newsletters went back to the inbox, or left it; cards came or went.
    _changes.add(null);
  }

  late final _listPrefs = ValueNotifier(_readListPrefs());

  static ListPrefs _readListPrefs() {
    try {
      final s = mbx.listSettings();
      return ListPrefs(
        order: ListOrder.values.byName(s.order.name),
        threads: s.threads,
        swipeRight: SwipeChoice.values.byName(s.swipeRight.name),
        swipeLeft: SwipeChoice.values.byName(s.swipeLeft.name),
      );
    } catch (_) {
      return const ListPrefs();
    }
  }

  @override
  ValueListenable<ListPrefs> get listPrefs => _listPrefs;

  @override
  Future<void> setListPrefs(ListPrefs prefs) async {
    mbx.setListSettings(
      settings: mbx.ListSettings(
        order: mbx.ListOrder.values.byName(prefs.order.name),
        threads: prefs.threads,
        swipeRight: mbx.SwipeAction.values.byName(prefs.swipeRight.name),
        swipeLeft: mbx.SwipeAction.values.byName(prefs.swipeLeft.name),
      ),
    );
    _listPrefs.value = prefs;
    _changes.add(null);
  }

  @override
  DesktopSettings get desktopSettings {
    try {
      final d = outside.desktopSettings();
      return DesktopSettings(
        keepRunning: d.keepRunning,
        startAtLogin: d.startAtLogin,
      );
    } catch (_) {
      return const DesktopSettings();
    }
  }

  @override
  set desktopSettings(DesktopSettings settings) =>
      saveDesktopSettings(settings).ignore();

  @override
  Future<void> saveDesktopSettings(DesktopSettings settings) =>
      outside.setDesktopSettings(
        settings: outside.DesktopSettings(
          keepRunning: settings.keepRunning,
          startAtLogin: settings.startAtLogin,
        ),
      );

  @override
  Future<bool> takeSwipeHint() async => engine.takeSwipeHint();
}
