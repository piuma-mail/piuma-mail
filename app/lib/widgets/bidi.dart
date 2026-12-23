import 'package:flutter/widgets.dart';

// Keeps a name written the other way, or the direction controls a sender
// hid in it, from scrambling the sentence around it.

/// Whether the layout around [context] reads right to left.
bool isRtl(BuildContext context) =>
    Directionality.maybeOf(context) == TextDirection.rtl;

/// [px] toward the reading start, for an optical nudge that lines a
/// control's glyph up with the text above it: left in English, right in
/// Arabic.
Offset towardStart(BuildContext context, double px) =>
    Offset(isRtl(context) ? px : -px, 0);

/// [text] with its own direction controls made harmless, for any string
/// that comes from outside: a sender's name or address, a subject, a
/// link's text, an attachment's or a server folder's name.
///
/// Embeddings, overrides and isolates (U+202A–U+202E, U+2066–U+2069)
/// become a visible U+FFFD, so "Bank\u202Egro.evil" can't show as
/// "Bank live.org" and a stray POP DIRECTIONAL ISOLATE can't close the
/// isolate [isolate] puts around it. The marks (LRM, RLM, ALM) become an
/// invisible WORD JOINER, which the bidi algorithm ignores. Every
/// replacement is one UTF-16 unit, like what it replaces, so offsets into
/// the text still hold. The core does the same (`core/src/bidi.rs`).
String safeBidi(String text) {
  if (!_hasBidiControl(text)) return text;
  final out = StringBuffer();
  for (final unit in text.codeUnits) {
    out.writeCharCode(switch (unit) {
      0x200E || 0x200F || 0x061C => 0x2060,
      >= 0x202A && <= 0x202E || >= 0x2066 && <= 0x2069 => 0xFFFD,
      _ => unit,
    });
  }
  return out.toString();
}

bool _hasBidiControl(String text) {
  for (final unit in text.codeUnits) {
    if (unit == 0x061C ||
        unit == 0x200E ||
        unit == 0x200F ||
        (unit >= 0x202A && unit <= 0x202E) ||
        (unit >= 0x2066 && unit <= 0x2069)) {
      return true;
    }
  }
  return false;
}

/// [text], made safe by [safeBidi], wrapped in FIRST STRONG ISOLATE …
/// POP DIRECTIONAL ISOLATE, so a name or subject written the other way
/// stays in one piece inside a sentence of the interface ("From {name}")
/// and doesn't pull its punctuation across. Empty text stays empty.
String isolate(String text) =>
    text.isEmpty ? text : '\u2068${safeBidi(text)}\u2069';

/// [text] made safe by [safeBidi], and isolated where it could scramble
/// the sentence it goes into: when it holds right-to-left letters, or the
/// interface reads right to left. Left-to-right text in a left-to-right
/// interface is left as it is.
String bidiArg(BuildContext context, String text) =>
    isRtl(context) || _hasRtl(text) ? isolate(text) : safeBidi(text);

/// Whether [text] has a character from the blocks Unicode sets aside for
/// right-to-left scripts, or a RIGHT-TO-LEFT MARK. Whole blocks, digits and
/// marks included: an isolate too many is invisible, one too few is not.
bool _hasRtl(String text) => text.runes.any(
  (r) =>
      r == 0x200F ||
      (r >= 0x0590 && r <= 0x08FF) ||
      (r >= 0xFB1D && r <= 0xFDFF) ||
      (r >= 0xFE70 && r <= 0xFEFF) ||
      (r >= 0x10800 && r <= 0x10FFF) ||
      (r >= 0x1E800 && r <= 0x1EFFF),
);

/// A [Text] for strings people wrote (a subject, a snippet, a name), made
/// safe by [safeBidi].
class BidiText extends StatelessWidget {
  const BidiText(
    this.data, {
    super.key,
    this.style,
    this.maxLines,
    this.overflow,
    this.softWrap,
    this.textAlign,
    this.semanticsLabel,
  });

  final String data;
  final TextStyle? style;
  final int? maxLines;
  final TextOverflow? overflow;
  final bool? softWrap;
  final TextAlign? textAlign;
  final String? semanticsLabel;

  @override
  Widget build(BuildContext context) => Text(
    safeBidi(data),
    style: style,
    maxLines: maxLines,
    overflow: overflow,
    softWrap: softWrap,
    textAlign: textAlign,
    semanticsLabel: semanticsLabel,
  );
}
