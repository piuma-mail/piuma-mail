part of '../reader.dart';

/// Printing the email, or the conversation, as it shows.
extension _ReaderPrinting on _ReaderState {
  /// Print, or save as PDF: the email as it shows, a conversation's
  /// every message oldest first, translated where it shows translated.
  Future<void> _print(MailRow row) async {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final source = widget.source;
    final account = source.accounts
        .where((a) => a.id == row.accountId)
        .firstOrNull;
    final thread = _thread;
    final messages = thread == null
        ? [row]
        : await thread.catchError((Object _) => [row]);
    final printed = <PrintMessage>[];
    for (final m in messages) {
      final readable = await source
          .readable(m)
          .then<Readable?>((r) => r, onError: (Object _) => null);
      final translation = _translations[m.key];
      var text = translation != null
          ? _plainText(translation, endQuote: thread == null)
          : await source.body(m).catchError((Object _) => '');
      // A conversation folds each message's quote away, as it shows.
      if (thread != null && translation == null) text = withoutEndQuote(text);
      final files = readable?.attachments ?? const <MailAttachment>[];
      final t = m.receivedAt;
      printed.add(
        PrintMessage(
          from: m.fromName.isEmpty
              ? m.fromEmail
              : '${m.fromName} <${m.fromEmail}>',
          to: m.to.isNotEmpty ? m.to : (_mine(m) ? '' : account?.email ?? ''),
          date: l.forwardDate(
            DateFormat.yMMMEd(locale).format(t),
            DateFormat.Hm(locale).format(t),
          ),
          text: text,
          attachments: files.isEmpty
              ? ''
              : l.printAttachments(
                  files
                      .map(
                        (a) =>
                            '${a.name} (${fileSize(a.size, locale: locale)})',
                      )
                      .join(', '),
                ),
        ),
      );
    }
    if (!mounted) return;
    try {
      await widget.printer(
        PrintEmail(
          subject:
              _subject ?? (row.subject.isEmpty ? l.noSubject : row.subject),
          messages: printed,
          fromLabel: l.from,
          toLabel: l.to,
          dateLabel: l.printDate,
        ),
      );
    } catch (_) {
      // The print window couldn't open: nothing was lost.
    }
  }

  /// [r]'s words as plain text, quotes marked with ">"; without the quote
  /// it ends with unless [endQuote].
  static String _plainText(Readable r, {required bool endQuote}) {
    final end = endQuote ? r.blocks.length : r.quoteStart;
    return [
      for (final b in r.blocks.take(end))
        if (b.kind != BlockKind.image && b.kind != BlockKind.rule)
          '> ' * b.quote +
              (b.kind == BlockKind.listItem ? '${b.marker} ' : '') +
              b.text,
    ].join('\n\n');
  }
}
