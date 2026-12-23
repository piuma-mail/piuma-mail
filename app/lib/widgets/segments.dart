import 'package:flutter/material.dart';

import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';

/// Two or three choices side by side, the picked one raised (Settings ›
/// Appearance and Notifications): 38 tall, each choice in a touch target of
/// [PiumaTouch.target].
class PiumaSegments extends StatelessWidget {
  const PiumaSegments({super.key, required this.label, required this.items});

  /// The empty room above and below the track, inside the touch targets.
  static const room = (PiumaTouch.target - _track) / 2;
  static const _track = 38.0, _inset = 3.0;

  final String label;
  final List<(String, bool, VoidCallback)> items;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final instant = reduceMotion(context);
    return Semantics(
      container: true,
      label: label,
      child: Stack(
        children: [
          Positioned.fill(
            top: room,
            bottom: room,
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: c.chip,
                borderRadius: BorderRadius.circular(PiumaRadius.field + _inset),
              ),
            ),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: _inset),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                for (final (i, (text, on, onTap)) in items.indexed) ...[
                  if (i > 0) const SizedBox(width: 2),
                  Semantics(
                    selected: on,
                    inMutuallyExclusiveGroup: true,
                    child: PiumaPressable(
                      onTap: onTap,
                      semanticLabel: text,
                      target: PiumaTouch.target,
                      child: AnimatedContainer(
                        duration: instant ? Duration.zero : PiumaMotion.press,
                        curve: PiumaMotion.curve,
                        height: _track - 2 * _inset,
                        padding: const EdgeInsets.symmetric(horizontal: 16),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: on
                              ? c.surface
                              : c.surface.withValues(alpha: 0),
                          borderRadius: BorderRadius.circular(
                            PiumaRadius.field,
                          ),
                          border: Border.all(
                            color: on ? c.line : c.line.withValues(alpha: 0),
                          ),
                        ),
                        child: ExcludeSemantics(
                          child: Text(
                            text,
                            style: TextStyle(
                              fontFamily: PiumaFonts.sans,
                              fontSize: PiumaFontSize.medium,
                              fontWeight: on
                                  ? FontWeight.w500
                                  : FontWeight.w400,
                              color: on ? c.fg : c.muted,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }
}
