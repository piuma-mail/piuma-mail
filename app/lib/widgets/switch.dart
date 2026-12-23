import 'package:flutter/widgets.dart';

import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';

/// Design system switch: 44×26, accent when on, the knob slides. It takes
/// a tap on [PiumaTouch.target] around it, so it is laid out that large;
/// rows give the room back with [room].
class PiumaSwitch extends StatelessWidget {
  const PiumaSwitch({
    super.key,
    required this.value,
    required this.onChanged,
    required this.label,
  });

  /// What a row takes off its padding, above and below, and gives to its
  /// words instead: the row stays as tall as its words ask for.
  static const room = 6.0;

  final bool value;
  final ValueChanged<bool>? onChanged;

  /// What it switches, for screen readers.
  final String label;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final duration = reduceMotion(context) ? Duration.zero : PiumaMotion.move;
    return Semantics(
      toggled: value,
      label: label,
      child: PiumaPressable(
        onTap: onChanged == null ? null : () => onChanged!(!value),
        target: PiumaTouch.target,
        // In line with whatever else ends a row.
        targetAlign: AlignmentDirectional.centerEnd,
        child: AnimatedContainer(
          duration: duration,
          curve: PiumaMotion.curve,
          width: 44,
          height: 26,
          padding: const EdgeInsets.all(3),
          decoration: BoxDecoration(
            color: value ? c.accent : c.switchOff,
            borderRadius: BorderRadius.circular(PiumaRadius.pill),
          ),
          child: AnimatedAlign(
            duration: duration,
            curve: PiumaMotion.curve,
            alignment: value
                ? AlignmentDirectional.centerEnd
                : AlignmentDirectional.centerStart,
            child: Container(
              width: 20,
              height: 20,
              decoration: BoxDecoration(
                // The knob stays white in both themes, as on the canvas.
                color: PiumaColors.light.surface,
                shape: BoxShape.circle,
                boxShadow: [
                  BoxShadow(
                    color: c.shadow.withValues(alpha: 0.35),
                    blurRadius: 2,
                    offset: const Offset(0, 1),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
