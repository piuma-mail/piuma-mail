part of '../reader.dart';

/// A message of a conversation, open: who wrote it and when, then the body
/// under the name. Tapping the header closes it (not the last one).
class _OpenMessage extends StatelessWidget {
  const _OpenMessage({
    required this.row,
    required this.name,
    required this.when,
    required this.onToggle,
    required this.child,
    this.indent = 54,
    this.avatar = 42,
    this.onSender,
    this.warned = false,
    this.envelope,
    this.line,
  });

  final MailRow row;
  final String name;
  final String when;

  /// Who it went to, once known, and the line saying so.
  final MailEnvelope? envelope;
  final String Function(String who)? line;

  /// The sender isn't who they say: the address shows on the phone too.
  final bool warned;
  final VoidCallback? onToggle;
  final ValueChanged<Rect>? onSender;
  final Widget child;

  /// How far the text sits in from the avatar's edge; none on the phone.
  final double indent;
  final double avatar;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(top: 18, bottom: 24),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _Tappable(
            onTap: onToggle,
            expanded: true,
            child: _SenderLine(
              row: row,
              account: null,
              when: when,
              envelope: envelope,
              line: line,
              name: name,
              avatar: avatar,
              email: avatar > 40,
              address: avatar <= 40 && warned,
              onSender: onSender,
            ),
          ),
          Padding(
            padding: EdgeInsetsDirectional.only(start: indent),
            child: child,
          ),
        ],
      ),
    );
  }
}

/// A message of a conversation, closed: name, time and its first words.
class _ClosedMessage extends StatelessWidget {
  const _ClosedMessage({
    required this.row,
    required this.name,
    required this.time,
    required this.onTap,
    this.avatar = 42,
  });

  final MailRow row;
  final String name;
  final String time;
  final VoidCallback onTap;
  final double avatar;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return _Tappable(
      onTap: onTap,
      expanded: false,
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 14),
        child: Row(
          children: [
            _Initials(
              row.sender,
              size: avatar,
              email: row.fromEmail,
              row: row,
              mine: name == AppLocalizations.of(context).youName,
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: PiumaFontSize.medium,
                            height: 1.35,
                            fontWeight: row.seen
                                ? FontWeight.w500
                                : FontWeight.w600,
                            color: c.fg,
                          ),
                        ),
                      ),
                      const SizedBox(width: 12),
                      Text(
                        time,
                        style: TextStyle(fontSize: 12, color: c.muted),
                      ),
                    ],
                  ),
                  BidiText(
                    row.preview,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: PiumaFontSize.medium,
                      height: 1.4,
                      color: c.muted,
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// "6 read messages" in a dashed box, with the faces of who wrote them.
class _FoldedMessages extends StatelessWidget {
  const _FoldedMessages({
    required this.rows,
    required this.label,
    required this.onTap,
    this.mine = const {},
  });

  final List<MailRow> rows;
  final String label;
  final VoidCallback onTap;

  /// The names your own messages go by, drawn "ME".
  final Set<String> mine;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final faces = <String>[];
    for (final r in rows) {
      if (!faces.contains(r.sender)) faces.add(r.sender);
    }
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 10),
      child: PiumaPressable(
        onTap: onTap,
        semanticLabel: label,
        child: CustomPaint(
          painter: _DashedBorder(
            color: Color.lerp(c.line, c.muted, .25)!,
            radius: PiumaRadius.button + 2,
          ),
          child: SizedBox(
            height: 44,
            child: Row(
              children: [
                const SizedBox(width: 12),
                SizedBox(
                  width: 26.0 + 22 * (faces.take(3).length - 1),
                  height: 26,
                  child: Stack(
                    children: [
                      for (final (i, f) in faces.take(3).indexed)
                        PositionedDirectional(
                          start: 22.0 * i,
                          child: Container(
                            decoration: BoxDecoration(
                              shape: BoxShape.circle,
                              border: Border.all(color: c.surface, width: 2),
                            ),
                            child: _Initials(
                              f,
                              size: 22,
                              fontSize: 11,
                              mine: mine.contains(f),
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    label,
                    style: TextStyle(
                      fontSize: PiumaFontSize.medium,
                      color: c.fg,
                    ),
                  ),
                ),
                PiumaIconView(PiumaIcon.chevronDown, color: c.muted),
                const SizedBox(width: 12),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _DashedBorder extends CustomPainter {
  _DashedBorder({required this.color, required this.radius});

  final Color color;
  final double radius;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1;
    final path = Path()
      ..addRRect(
        RRect.fromRectAndRadius(
          (Offset.zero & size).deflate(.5),
          Radius.circular(radius),
        ),
      );
    for (final metric in path.computeMetrics()) {
      for (double d = 0; d < metric.length; d += 7) {
        canvas.drawPath(metric.extractPath(d, d + 4), paint);
      }
    }
  }

  @override
  bool shouldRepaint(_DashedBorder old) =>
      old.color != color || old.radius != radius;
}

/// "2 new" over a line, before the first unread message.
class _NewLine extends StatelessWidget {
  const _NewLine(this.label);
  final String label;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 14, bottom: 2),
      child: Row(
        children: [
          Text(
            label.toUpperCase(),
            style: PiumaType.label.copyWith(
              color: c.accentText,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Container(height: 1, color: c.accent.withValues(alpha: .25)),
          ),
        ],
      ),
    );
  }
}

/// "··· quoted text hidden", which opens the quote.
class _QuoteToggle extends StatelessWidget {
  const _QuoteToggle({
    required this.label,
    required this.semanticLabel,
    required this.onTap,
  });

  final String label;
  final String semanticLabel;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: semanticLabel,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
        decoration: BoxDecoration(
          color: c.bg,
          borderRadius: BorderRadius.circular(6),
        ),
        child: Text(label, style: TextStyle(fontSize: 13, color: c.muted)),
      ),
    );
  }
}

/// A header that opens or closes its message.
class _Tappable extends StatelessWidget {
  const _Tappable({
    required this.onTap,
    required this.expanded,
    required this.child,
  });

  final VoidCallback? onTap;
  final bool expanded;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    if (onTap == null) return child;
    return Semantics(
      button: true,
      expanded: expanded,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: MouseRegion(cursor: SystemMouseCursors.click, child: child),
      ),
    );
  }
}
