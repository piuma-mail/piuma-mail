part of '../reader.dart';

/// The reading pane with nothing open, as in `DesktopSelect`.
class _NoneSelected extends StatelessWidget {
  const _NoneSelected({this.touch = false});

  /// On a tablet: "Tap a message to read it", with no keys.
  final bool touch;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final apple =
        defaultTargetPlatform == TargetPlatform.macOS ||
        defaultTargetPlatform == TargetPlatform.iOS;
    final keys = apple ? '⌘A' : 'Ctrl A';
    final hint = touch ? l.readerEmptyTap : l.readerEmptyHint(keys);
    final at = hint.indexOf(keys);
    final style = TextStyle(
      fontFamily: PiumaFonts.sans,
      fontSize: 13,
      height: 1.45,
      color: c.muted,
    );
    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 320),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            PiumaIconView(PiumaIcon.inbox, size: 28, color: c.muted),
            const SizedBox(height: 10),
            Text(
              l.readerEmptyTitle,
              textAlign: TextAlign.center,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: PiumaFontSize.large,
                fontWeight: FontWeight.w600,
                color: c.fg,
              ),
            ),
            const SizedBox(height: 10),
            Text.rich(
              at < 0
                  ? TextSpan(text: hint)
                  : TextSpan(
                      children: [
                        TextSpan(text: hint.substring(0, at)),
                        TextSpan(
                          text: keys,
                          style: const TextStyle(fontFamily: PiumaFonts.mono),
                        ),
                        TextSpan(text: hint.substring(at + keys.length)),
                      ],
                    ),
              textAlign: TextAlign.center,
              style: style,
            ),
          ],
        ),
      ),
    );
  }
}
