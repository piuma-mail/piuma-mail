import 'package:flutter/foundation.dart';

/// The words selected in the reader right now, for a reply that quotes
/// only them; null when nothing is selected.
final readerSelection = ValueNotifier<String?>(null);

final _space = RegExp(r'\s+');

/// The `>` marks that open a quoted line, as the reader leaves them out
/// (`Readable.fromText`): "> ", ">> " and "> > " alike.
final _quoteMarks = RegExp(r'^[ \t]*(?:>[ \t]?)+', multiLine: true);

/// A list item's marker: the reader's "•" or "1.", or the "* " and "- "
/// a plain text body writes instead. Taken out wherever it stands alone
/// between spaces, not only at a line's start, so a body wrapped before
/// "2026." or "- " still matches a selection where it sits mid-line.
final _listMarks = RegExp(
  r'(^|\s)(?:[\u2022\u25E6\u25AA\u2023*+\-]|\d{1,9}[.)])(?=\s|$)',
  multiLine: true,
);

/// What a reply to [body] quotes: the [selection] when [trim] is on and
/// the words are part of [body] (so a selection left in another message
/// never counts), else the whole of it. The reader shows quoted text
/// without its `>` marks and may draw a list's markers differently, so
/// both are matched without them; the selection is quoted as it is.
String quoteSource(String body, String? selection, {required bool trim}) {
  final whole = withoutPlaceholders(body);
  final picked = withoutPlaceholders(selection ?? '').trim();
  if (!trim || picked.isEmpty) return whole;
  String flat(String t) => t
      .replaceAll('\r\n', '\n')
      .replaceAll(_quoteMarks, '')
      .replaceAllMapped(_listMarks, (m) => m[1]!)
      .replaceAll(_space, ' ')
      .trim();
  return flat(whole).contains(flat(picked)) ? picked : whole;
}

/// [text] without the object replacement character, which compose keeps
/// for its own pictures: some mailers (Apple Mail's plain text) leave it
/// where a picture was, and in a quote it would take a picture's place.
String withoutPlaceholders(String text) => text.replaceAll('\uFFFC', '');

/// [text] as quoted lines, each starting with "> ".
String quoteLines(String text) =>
    withoutPlaceholders(text)
        .replaceAll('\r\n', '\n')
        .trimRight()
        .split('\n')
        .map((line) => line.isEmpty ? '>' : '> $line')
        .join('\n');

/// The body of a reply: [text] above the [header] and its [quoted] lines,
/// or, with [below], under them.
String replyBody({
  required String text,
  required String header,
  required String quoted,
  required bool below,
}) => below ? '$header\n$quoted\n\n$text' : '$text\n\n$header\n$quoted';

/// Where the caret starts in a reply's [body]: under a quote that opens
/// it, else above the quote, after any words carried over.
int replyCaret(String body) {
  final lines = body.split('\n');
  if (lines.length > 1 &&
      lines.first.trimRight().endsWith(':') &&
      lines[1].startsWith('>')) {
    return body.length;
  }
  final i = body.indexOf('\n\n');
  return i > 0 ? i : 0;
}
