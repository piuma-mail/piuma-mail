import 'dart:ui';

import 'package:flutter/foundation.dart';

/// How this device calls itself to the others in Devices & sync: a
/// `laptop`, a `phone`, or a `tablet` when its screen (not the window,
/// which Split View makes narrow) is at least 600 on its short side.
String deviceKind([Size? screen]) {
  switch (defaultTargetPlatform) {
    case TargetPlatform.android || TargetPlatform.iOS:
      final side = (screen ?? _screen())?.shortestSide ?? 0;
      return side >= 600 ? 'tablet' : 'phone';
    default:
      return 'laptop';
  }
}

/// The screen's size in logical pixels; null before there is one.
Size? _screen() {
  final view = PlatformDispatcher.instance.views.firstOrNull;
  if (view == null) return null;
  final display = view.display;
  if (!display.size.isEmpty) return display.size / display.devicePixelRatio;
  if (view.physicalSize.isEmpty) return null;
  return view.physicalSize / view.devicePixelRatio;
}
