part of '../reader.dart';

/// "In short" above a long conversation, as in `FeatureSummary`: its
/// decisions and figures, and "Your turn" when the last message asks
/// something of you.
class InShort extends StatelessWidget {
  const InShort({super.key, required this.brief});

  final ThreadBrief brief;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final text = TextStyle(
      fontFamily: PiumaFonts.sans,
      fontSize: PiumaFontSize.medium,
      height: 1.45,
      color: c.fg,
    );
    return Semantics(
      container: true,
      label: l.inShort,
      child: Container(
        padding: const EdgeInsets.all(PiumaSpace.s16),
        decoration: BoxDecoration(
          color: c.bg,
          borderRadius: BorderRadius.circular(PiumaRadius.group),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    l.inShort,
                    style: text.copyWith(
                      fontSize: 15,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
                PiumaIconView(PiumaIcon.phone, size: 13, color: c.muted),
                const SizedBox(width: 5),
                Text(
                  l.generatedOnDevice,
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: 12,
                    color: c.muted,
                  ),
                ),
              ],
            ),
            for (final p in brief.points)
              Padding(
                padding: const EdgeInsets.only(top: 6),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SizedBox(
                      width: 18,
                      child: Text('•', style: text.copyWith(color: c.muted)),
                    ),
                    Expanded(child: Text(p, style: text)),
                  ],
                ),
              ),
            if (brief.yourTurn case final turn?) ...[
              const SizedBox(height: 10),
              Container(
                padding: const EdgeInsets.symmetric(
                  horizontal: PiumaSpace.s12,
                  vertical: 10,
                ),
                decoration: BoxDecoration(
                  color: c.surface,
                  borderRadius: BorderRadius.circular(PiumaRadius.button),
                ),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Padding(
                      padding: const EdgeInsetsDirectional.only(
                        top: 6,
                        end: 10,
                      ),
                      child: Container(
                        width: 8,
                        height: 8,
                        decoration: BoxDecoration(
                          color: c.accent,
                          shape: BoxShape.circle,
                        ),
                      ),
                    ),
                    Expanded(
                      child: Text.rich(
                        TextSpan(
                          children: [
                            TextSpan(
                              text: l.yourTurn,
                              style: const TextStyle(
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            TextSpan(
                              text:
                                  ' ${brief.askedBy.isEmpty ? turn : l.yourTurnAsks(bidiArg(context, brief.askedBy), turn)}',
                            ),
                          ],
                        ),
                        style: text,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

/// A small outlined button in the conversation's header on the phone.
class _Pill extends StatelessWidget {
  const _Pill({required this.label, required this.onTap, this.on = false});

  final String label;
  final VoidCallback onTap;
  final bool on;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      selected: on,
      child: PiumaPressable(
        onTap: onTap,
        semanticLabel: label,
        child: AnimatedContainer(
          duration: reduceMotion(context) ? Duration.zero : PiumaMotion.press,
          curve: PiumaMotion.curve,
          height: 30,
          padding: const EdgeInsets.symmetric(horizontal: 10),
          decoration: BoxDecoration(
            color: on ? c.chip : c.surface,
            border: Border.all(color: c.line),
            borderRadius: BorderRadius.circular(PiumaRadius.pill),
          ),
          child: ExcludeSemantics(
            child: Center(
              widthFactor: 1,
              child: Text(
                label,
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 13,
                  color: c.fg,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
