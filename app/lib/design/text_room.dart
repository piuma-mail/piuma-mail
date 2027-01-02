import 'package:flutter/widgets.dart';

/// How much taller than at its normal size one line of [fontSize] text is,
/// [height] times as tall as its letters, when the person reads larger text
/// (the phone's font size): what a box with a fixed height adds to hold it.
/// Nothing at normal size or below, so the box stays as designed.
double textRoom(TextScaler scaler, double fontSize, {double height = 1.45}) {
  final more = (scaler.scale(fontSize) - fontSize) * height;
  // A line is laid out on whole pixels, which can add one either side.
  return more <= 0 ? 0 : more.ceilToDouble() + 1;
}
