import 'dart:async';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:intl/intl.dart';

import '../design/icons.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../widgets/button.dart';
import '../widgets/dialog.dart';
import '../widgets/load_failed.dart';
import 'account_data.dart';
import 'civil_date.dart';
import 'message_body.dart';
import 'reader.dart' show MessageView;
import 'vault.dart' show ZoneTile;
import '../widgets/bidi.dart';

/// How many newsletters the list loads; older ones archive themselves.
const _limit = 300;

/// "today", "yesterday", the weekday this week, the date before.
String newsletterDay(
  AppLocalizations l,
  DateTime t,
  DateTime now,
  String locale,
) {
  final days = civilDaysBetween(t, now);
  if (days <= 0) return l.dayToday;
  if (days == 1) return l.dayYesterday;
  if (days < 7) return DateFormat.E(locale).format(t);
  return DateFormat.MMMd(locale).format(t);
}

/// "8 min read · arrived at 7:02", or on a date when not today.
String newsletterArrival(
  AppLocalizations l,
  Newsletter n,
  DateTime now,
  String locale,
) {
  final t = n.row.receivedAt;
  final today = t.year == now.year && t.month == now.month && t.day == now.day;
  final time = DateFormat.Hm(locale).format(t);
  final date = DateFormat.MMMd(locale).format(t);
  return switch ((n.minutes > 0, today)) {
    (true, true) => l.newsletterReadTime(n.minutes, time),
    (true, false) => l.newsletterReadTimeOn(n.minutes, date),
    (false, true) => l.newsletterArrived(time),
    (false, false) => l.newsletterArrivedOn(date),
  };
}

/// What the header says: "3 reads · 23 min", or "All read".
String newslettersSummary(
  AppLocalizations l,
  List<Newsletter> letters, {
  bool long = false,
}) {
  if (letters.isEmpty) return l.newslettersEmpty;
  final (count, minutes) = _toRead(letters);
  return [
    l.newslettersToRead(count),
    if (count > 0 && minutes > 0)
      long ? l.newslettersMinutesLong(minutes) : l.newslettersMinutes(minutes),
  ].join(' · ');
}

/// Unread ones and the minutes they take.
(int, int) _toRead(List<Newsletter> letters) {
  var count = 0, minutes = 0;
  for (final n in letters) {
    if (n.row.seen) continue;
    count++;
    minutes += n.minutes;
  }
  return (count, minutes);
}

/// The issues last read, per source and account: shown at once when
/// Newsletters opens again, while they're read afresh.
final _lastLetters = Expando<Map<int?, List<Newsletter>>>();

/// Newsletters read elsewhere, for every account, kept so the page has
/// them the first time it opens too.
void rememberNewsletters(MailSource source, List<Newsletter> letters) =>
    (_lastLetters[source] ??= {})[null] = letters;

/// How many issues Newsletters lists at most.
const newsletterLimit = _limit;

/// Keeps Newsletters loaded, and fresh when the mail changes.
mixin _Letters<T extends StatefulWidget> on AccountData<T, List<Newsletter>> {
  @override
  Expando<Map<int?, List<Newsletter>>> get kept => _lastLetters;

  @override
  Future<List<Newsletter>> read(MailSource source, int? account) =>
      source.newsletters(0, _limit, account: account);

  List<Newsletter>? get letters => data;

  /// They couldn't be read, and there are none to show instead.
  bool get broken => failed && (letters ?? const []).isEmpty;
}

/// The left half of `DesktopEdicola`: the date, "Newsletters" with what
/// is left to read, and one row per issue.
class NewsletterList extends StatefulWidget {
  const NewsletterList({
    super.key,
    required this.source,
    required this.now,
    required this.onSelect,
    this.selected,
    this.account,
  });

  final MailSource source;
  final DateTime Function() now;
  final ValueChanged<MailRow> onSelect;
  final Object? selected;
  final int? account;

  @override
  State<NewsletterList> createState() => _NewsletterListState();
}

class _NewsletterListState extends State<NewsletterList>
    with
        AccountData<NewsletterList, List<Newsletter>>,
        _Letters<NewsletterList> {
  @override
  MailSource get source => widget.source;

  @override
  int? get account => widget.account;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final now = widget.now();
    final letters = this.letters ?? const <Newsletter>[];
    return ListView(
      padding: const EdgeInsets.fromLTRB(12, 22, 12, 16),
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                DateFormat.MMMMEEEEd(locale).format(now).toUpperCase(),
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: PiumaFontSize.label,
                  fontWeight: FontWeight.w600,
                  letterSpacing: 0.96,
                  color: c.muted,
                ),
              ),
              Wrap(
                crossAxisAlignment: WrapCrossAlignment.end,
                spacing: 12,
                children: [
                  Semantics(
                    header: true,
                    child: Text(
                      l.folderNewsletters,
                      style: TextStyle(
                        fontFamily: PiumaFonts.sans,
                        fontSize: 28,
                        height: 1.15,
                        fontWeight: FontWeight.w600,
                        letterSpacing: -0.84,
                        color: c.fg,
                      ),
                    ),
                  ),
                  if (this.letters != null && !broken)
                    Padding(
                      padding: const EdgeInsets.only(bottom: 4),
                      child: Text(
                        newslettersSummary(l, letters),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: PiumaFontSize.small,
                          color: c.muted,
                        ),
                      ),
                    ),
                ],
              ),
            ],
          ),
        ),
        if (broken)
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 6, 10, 10),
            child: LoadFailed(text: l.newslettersFailed, onRetry: retry),
          ),
        for (final n in letters)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: _DesktopRow(
              source: widget.source,
              letter: n,
              when: newsletterDay(l, n.row.receivedAt, now, locale),
              selected: n.row.key == widget.selected,
              onTap: () => widget.onSelect(n.row),
            ),
          ),
      ],
    );
  }
}

class _DesktopRow extends StatelessWidget {
  const _DesktopRow({
    required this.source,
    required this.letter,
    required this.when,
    required this.selected,
    required this.onTap,
  });

  final MailSource source;
  final Newsletter letter;
  final String when;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final row = letter.row;
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: '${row.sender}, ${row.subject}',
      child: AnimatedContainer(
        duration: reduceMotion(context) ? Duration.zero : PiumaMotion.press,
        curve: PiumaMotion.curve,
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 12),
        decoration: BoxDecoration(
          color: selected ? c.sel : const Color(0x00000000),
          borderRadius: BorderRadius.circular(PiumaRadius.button),
        ),
        child: ExcludeSemantics(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              NewsletterPicture(
                source: source,
                row: row,
                radius: PiumaRadius.button,
                width: 52,
                height: 52,
                right: PiumaSpace.s12,
              ),
              Expanded(
                child: _RowText(
                  source: row.sender,
                  title: row.subject,
                  meta: letter.minutes > 0
                      ? l.newsletterRowMeta(letter.minutes, when)
                      : when,
                  unread: !row.seen,
                  sizes: (11, PiumaFontSize.body, PiumaFontSize.label),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Source in capitals, the title (heavier when unread), then the meta.
class _RowText extends StatelessWidget {
  const _RowText({
    required this.source,
    required this.title,
    required this.meta,
    required this.unread,
    required this.sizes,
  });

  final String source;
  final String title;
  final String meta;
  final bool unread;

  /// Source, title and meta font sizes.
  final (double, double, double) sizes;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final (s, t, m) = sizes;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        BidiText(
          source.toUpperCase(),
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: s,
            fontWeight: FontWeight.w600,
            letterSpacing: s * 0.05,
            color: c.muted,
          ),
        ),
        const SizedBox(height: 2),
        BidiText(
          title,
          maxLines: 3,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: t,
            height: 1.3,
            fontWeight: unread ? FontWeight.w600 : FontWeight.w400,
            letterSpacing: t > 16 ? -0.17 : 0,
            color: c.fg,
          ),
        ),
        const SizedBox(height: 2),
        Text(
          meta,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: m,
            color: c.muted,
          ),
        ),
      ],
    );
  }
}

/// The right half of `DesktopEdicola`: who sent it, Read later and
/// Unsubscribe, then the issue set as an article.
class NewsletterPane extends StatefulWidget {
  const NewsletterPane({
    super.key,
    required this.source,
    required this.row,
    required this.now,
    required this.onReadLater,
    required this.onToast,
    this.onBack,
  });

  final MailSource source;
  final MailRow? row;
  final DateTime Function() now;
  final ValueChanged<MailRow> onReadLater;
  final ValueChanged<String> onToast;

  /// Back to the list, when the pane covers it.
  final VoidCallback? onBack;

  @override
  State<NewsletterPane> createState() => _NewsletterPaneState();
}

class _NewsletterPaneState extends State<NewsletterPane> {
  late final _images = RemoteImages(widget.source);

  /// The open issue's reading time, once known.
  Future<List<Newsletter>>? _letter;

  @override
  void initState() {
    super.initState();
    _find();
  }

  @override
  void didUpdateWidget(NewsletterPane old) {
    super.didUpdateWidget(old);
    if (old.row?.key != widget.row?.key) _find();
  }

  void _find() => _letter = widget.row == null
      ? null
      : widget.source.newsletters(0, _limit);

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final row = widget.row;
    if (row == null) {
      return Center(
        child: Text(
          l.nothingSelected,
          style: TextStyle(fontSize: PiumaFontSize.medium, color: c.muted),
        ),
      );
    }
    final locale = Localizations.localeOf(context).toLanguageTag();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Container(
          // The back button's room is inside its target.
          padding: widget.onBack == null
              ? const EdgeInsets.symmetric(horizontal: 20, vertical: 14)
              : const EdgeInsetsDirectional.fromSTEB(6, 6, 20, 6),
          decoration: BoxDecoration(
            border: Border(bottom: BorderSide(color: c.line)),
          ),
          child: Row(
            children: [
              if (widget.onBack case final back?) ...[
                PiumaPressable(
                  onTap: back,
                  semanticLabel: l.back,
                  target: PiumaTouch.target,
                  child: PiumaIconView(
                    PiumaIcon.chevronLeft,
                    size: 20,
                    color: c.accentText,
                  ),
                ),
              ],
              Expanded(
                child: Text(
                  '${bidiArg(context, row.sender)} · ${bidiArg(context, row.fromEmail)}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: PiumaFontSize.small,
                    color: c.muted,
                  ),
                ),
              ),
              const SizedBox(width: 6),
              PiumaButton(
                label: l.readLater,
                kind: PiumaButtonKind.secondary,
                size: PiumaButtonSize.compact,
                onPressed: () => widget.onReadLater(row),
              ),
              const SizedBox(width: 6),
              PiumaButton(
                label: l.unsubscribe,
                kind: PiumaButtonKind.secondary,
                size: PiumaButtonSize.compact,
                onPressed: () => unsubscribeFrom(
                  context,
                  widget.source,
                  row,
                  onToast: widget.onToast,
                ),
              ),
            ],
          ),
        ),
        Expanded(
          child: SingleChildScrollView(
            key: PageStorageKey(row.key),
            padding: const EdgeInsets.symmetric(horizontal: 32, vertical: 44),
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 620),
                child: PiumaEnter(
                  key: ValueKey(row.key),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        safeBidi(row.sender.toUpperCase()),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: PiumaFontSize.label,
                          fontWeight: FontWeight.w600,
                          letterSpacing: 0.96,
                          color: c.accentText,
                        ),
                      ),
                      const SizedBox(height: 10),
                      SelectableText(
                        safeBidi(row.subject),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 38,
                          height: 1.12,
                          fontWeight: FontWeight.w600,
                          letterSpacing: -1.14,
                          color: c.fg,
                        ),
                      ),
                      const SizedBox(height: 14),
                      FutureBuilder<List<Newsletter>>(
                        future: _letter,
                        builder: (context, snap) {
                          final n = (snap.data ?? const <Newsletter>[])
                              .where((n) => n.row.key == row.key)
                              .firstOrNull;
                          return Text(
                            newsletterArrival(
                              l,
                              n ?? Newsletter(row),
                              widget.now(),
                              locale,
                            ),
                            style: TextStyle(
                              fontFamily: PiumaFonts.sans,
                              fontSize: PiumaFontSize.medium,
                              color: c.muted,
                            ),
                          );
                        },
                      ),
                      const SizedBox(height: 6),
                      MessageView(
                        key: ValueKey(row.key),
                        source: widget.source,
                        row: row,
                        images: _images,
                        article: true,
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// `PhoneEdicola`: "‹ Inbox", the date and what is left to read, the
/// newest unread issue as a cover, then the rest.
class PhoneNewsletters extends StatefulWidget {
  const PhoneNewsletters({
    super.key,
    required this.source,
    required this.now,
    required this.onBack,
    required this.onOpen,
    this.account,
  });

  final MailSource source;
  final DateTime Function() now;
  final VoidCallback onBack;
  final ValueChanged<MailRow> onOpen;
  final int? account;

  @override
  State<PhoneNewsletters> createState() => _PhoneNewslettersState();
}

class _PhoneNewslettersState extends State<PhoneNewsletters>
    with
        AccountData<PhoneNewsletters, List<Newsletter>>,
        _Letters<PhoneNewsletters> {
  @override
  MailSource get source => widget.source;

  @override
  int? get account => widget.account;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final now = widget.now();
    final letters = this.letters ?? const <Newsletter>[];
    final cover = letters.where((n) => !n.row.seen).firstOrNull;
    final rest = [
      for (final n in letters)
        if (n != cover) n,
    ];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(8, 2, 8, 2),
          child: Align(
            alignment: AlignmentDirectional.centerStart,
            child: PiumaPressable(
              onTap: widget.onBack,
              semanticLabel: l.inbox,
              child: SizedBox(
                height: PiumaTouch.target,
                child: Padding(
                  padding: const EdgeInsetsDirectional.fromSTEB(4, 0, 10, 0),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      PiumaIconView(
                        PiumaIcon.chevronLeft,
                        size: 22,
                        color: c.accentText,
                      ),
                      const SizedBox(width: 2),
                      ExcludeSemantics(
                        child: Text(
                          l.inbox,
                          style: TextStyle(
                            fontSize: PiumaFontSize.large,
                            color: c.accentText,
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
        Expanded(
          child: ListView(
            padding: EdgeInsets.zero,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(22, 8, 22, 16),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      DateFormat.MMMMEEEEd(locale).format(now).toUpperCase(),
                      style: TextStyle(
                        fontFamily: PiumaFonts.sans,
                        fontSize: PiumaFontSize.label,
                        fontWeight: FontWeight.w600,
                        letterSpacing: 0.96,
                        color: c.muted,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Semantics(
                      header: true,
                      child: Text(
                        l.folderNewsletters,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 30,
                          height: 1.2,
                          fontWeight: FontWeight.w600,
                          letterSpacing: -0.9,
                          color: c.fg,
                        ),
                      ),
                    ),
                    const SizedBox(height: 2),
                    if (this.letters != null && !broken)
                      Text(
                        newslettersSummary(l, letters, long: true),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: PiumaFontSize.medium,
                          color: c.muted,
                        ),
                      ),
                  ],
                ),
              ),
              if (broken)
                Padding(
                  padding: const EdgeInsets.fromLTRB(22, 0, 22, 16),
                  child: LoadFailed(
                    text: l.newslettersFailed,
                    onRetry: retry,
                    phone: true,
                  ),
                ),
              if (cover != null)
                _Cover(
                  source: widget.source,
                  letter: cover,
                  arrival: newsletterArrival(l, cover, now, locale),
                  onTap: () => widget.onOpen(cover.row),
                ),
              for (final n in rest)
                _PhoneRow(
                  source: widget.source,
                  letter: n,
                  when: newsletterDay(l, n.row.receivedAt, now, locale),
                  onTap: () => widget.onOpen(n.row),
                ),
              if (letters.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.fromLTRB(22, 18, 22, 24),
                  child: Text(
                    l.newslettersArchiveNote,
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: PiumaFontSize.small,
                      color: c.muted,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

/// The newest unread issue, with its first photo as a cover when the
/// sender is trusted; text-only otherwise.
class _Cover extends StatelessWidget {
  const _Cover({
    required this.source,
    required this.letter,
    required this.arrival,
    required this.onTap,
  });

  final MailSource source;
  final Newsletter letter;
  final String arrival;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final row = letter.row;
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: '${row.sender}, ${row.subject}',
      child: ExcludeSemantics(
        child: Container(
          margin: const EdgeInsets.symmetric(horizontal: 22),
          padding: const EdgeInsets.only(bottom: 20),
          decoration: BoxDecoration(
            border: Border(bottom: BorderSide(color: c.line)),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              NewsletterPicture(
                source: source,
                row: row,
                radius: PiumaRadius.card,
                width: double.infinity,
                height: 190,
                bottom: PiumaSpace.s16,
              ),
              Text(
                safeBidi(row.sender.toUpperCase()),
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: PiumaFontSize.label,
                  fontWeight: FontWeight.w600,
                  letterSpacing: 0.72,
                  color: c.accentText,
                ),
              ),
              const SizedBox(height: 4),
              Text(
                safeBidi(row.subject),
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 23,
                  height: 1.2,
                  fontWeight: FontWeight.w600,
                  letterSpacing: -0.46,
                  color: c.fg,
                ),
              ),
              if (row.preview.isNotEmpty) ...[
                const SizedBox(height: 8),
                BidiText(
                  row.preview,
                  maxLines: 3,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: PiumaFontSize.body,
                    height: 1.55,
                    color: c.muted,
                  ),
                ),
              ],
              const SizedBox(height: 10),
              Text(
                arrival,
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: PiumaFontSize.small,
                  color: c.muted,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _PhoneRow extends StatelessWidget {
  const _PhoneRow({
    required this.source,
    required this.letter,
    required this.when,
    required this.onTap,
  });

  final MailSource source;
  final Newsletter letter;
  final String when;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final row = letter.row;
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: '${row.sender}, ${row.subject}',
      child: ExcludeSemantics(
        child: Container(
          margin: const EdgeInsets.symmetric(horizontal: 22),
          padding: const EdgeInsets.symmetric(vertical: 16),
          decoration: BoxDecoration(
            border: Border(bottom: BorderSide(color: c.line)),
          ),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: _RowText(
                  source: row.sender,
                  title: row.subject,
                  meta: letter.minutes > 0
                      ? l.newsletterRowMeta(letter.minutes, when)
                      : when,
                  unread: !row.seen,
                  sizes: (
                    PiumaFontSize.label,
                    PiumaFontSize.subtitle,
                    PiumaFontSize.small,
                  ),
                ),
              ),
              NewsletterPicture(
                source: source,
                row: row,
                radius: PiumaRadius.row,
                width: 64,
                height: 64,
                left: PiumaSpace.s16,
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// The Newsletters tile at the top of the phone list (`ZonesToApprove`):
/// how many are new.
class NewslettersTile extends StatelessWidget {
  const NewslettersTile({super.key, required this.unread, required this.onTap});

  final int unread;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return ZoneTile(
      icon: PiumaIcon.newsletter,
      title: l.folderNewsletters,
      line: unread > 0 ? l.newslettersNew(unread) : l.zoneNothingNew,
      semanticLabel: l.newslettersTileLabel(unread),
      onTap: onTap,
    );
  }
}

/// Asks, then leaves the list [row] came from: one request, a message to
/// its address, or its page in the browser. "Always in Inbox" is there
/// too, for a sender that is not a newsletter at all.
Future<void> unsubscribeFrom(
  BuildContext context,
  MailSource source,
  MailRow row, {
  required ValueChanged<String> onToast,
}) async {
  final l = AppLocalizations.of(context);
  final info = await source.unsubscribeInfo(row);
  if (!context.mounted) return;
  // For the toasts after the dialog, when [context] may be gone.
  final who = bidiArg(context, row.sender);
  final choice = await showPiumaDialog<_Choice>(
    context,
    label: l.unsubscribeTitle(who),
    builder: (context) => _Unsubscribe(row: row, info: info),
  );
  switch (choice) {
    case null:
      return;
    case _Choice.inbox:
      await source.setSenderZone(row.fromEmail, MailFolder.inbox);
      onToast(l.alwaysInInboxDone(who));
    case _Choice.leave when info.kind == UnsubscribeKind.page:
      if (context.mounted) await openLink(context, info.address);
    case _Choice.leave:
      try {
        await source.unsubscribe(row);
        onToast(l.unsubscribeDone(who));
      } catch (_) {
        onToast(l.unsubscribeFailed);
      }
  }
}

enum _Choice { leave, inbox }

class _Unsubscribe extends StatelessWidget {
  const _Unsubscribe({required this.row, required this.info});

  final MailRow row;
  final UnsubscribeInfo info;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final body = switch (info.kind) {
      UnsubscribeKind.oneClick => l.unsubscribeOneClick(
        bidiArg(context, row.sender),
      ),
      UnsubscribeKind.mail => l.unsubscribeMail(bidiArg(context, info.address)),
      UnsubscribeKind.page => l.unsubscribePage,
      UnsubscribeKind.none => l.unsubscribeNone(bidiArg(context, row.sender)),
    };
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          l.unsubscribeTitle(bidiArg(context, row.sender)),
          style: PiumaType.subtitle.copyWith(color: c.fg),
        ),
        const SizedBox(height: PiumaSpace.s12),
        Text(body, style: PiumaType.body.copyWith(color: c.fg)),
        if (info.kind == UnsubscribeKind.mail) ...[
          const SizedBox(height: PiumaSpace.s12),
          UnsubscribeMailPreview(info: info),
        ],
        const SizedBox(height: PiumaSpace.s24),
        Wrap(
          alignment: WrapAlignment.end,
          spacing: PiumaSpace.s8,
          runSpacing: PiumaSpace.s8,
          children: [
            PiumaButton(
              label: l.alwaysInInbox,
              kind: PiumaButtonKind.tertiary,
              onPressed: () => Navigator.of(context).pop(_Choice.inbox),
            ),
            if (info.kind != UnsubscribeKind.none)
              PiumaButton(
                label: info.kind == UnsubscribeKind.page
                    ? l.unsubscribeOpen
                    : l.unsubscribeConfirm,
                onPressed: () => Navigator.of(context).pop(_Choice.leave),
              )
            else
              PiumaButton(
                label: l.cancel,
                kind: PiumaButtonKind.secondary,
                onPressed: () => Navigator.of(context).pop(),
              ),
          ],
        ),
      ],
    );
  }
}

/// The message a `mailto:` unsubscribe sends from the person's account,
/// as the list's header wrote it: address, subject and text, shown in
/// full before anything goes out.
class UnsubscribeMailPreview extends StatelessWidget {
  const UnsubscribeMailPreview({super.key, required this.info});

  final UnsubscribeInfo info;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final mono = PiumaType.mono.copyWith(
      color: c.muted,
      fontSize: PiumaFontSize.label,
    );
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(PiumaSpace.s12),
      decoration: BoxDecoration(
        color: c.soft,
        borderRadius: BorderRadius.circular(PiumaRadius.field),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l.unsubscribeMailTo(bidiArg(context, info.address)),
            style: mono,
          ),
          const SizedBox(height: PiumaSpace.s4),
          Text(
            l.unsubscribeMailSubject(bidiArg(context, info.subject)),
            style: mono,
          ),
          if (info.body.trim().isNotEmpty) ...[
            const SizedBox(height: PiumaSpace.s8),
            Text(
              info.body.trim(),
              maxLines: 8,
              overflow: TextOverflow.ellipsis,
              style: mono,
            ),
          ],
        ],
      ),
    );
  }
}

/// Asks before a `mailto:` unsubscribe goes out, showing the message
/// ([UnsubscribeMailPreview]). True when the person sends it.
Future<bool> confirmUnsubscribeMail(
  BuildContext context,
  MailRow row,
  UnsubscribeInfo info,
) async {
  final l = AppLocalizations.of(context);
  final send = await showPiumaDialog<bool>(
    context,
    label: l.unsubscribeTitle(bidiArg(context, row.sender)),
    builder: (context) {
      final c = PiumaTheme.of(context);
      return Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l.unsubscribeTitle(bidiArg(context, row.sender)),
            style: PiumaType.subtitle.copyWith(color: c.fg),
          ),
          const SizedBox(height: PiumaSpace.s12),
          Text(
            l.unsubscribeMail(bidiArg(context, info.address)),
            style: PiumaType.body.copyWith(color: c.fg),
          ),
          const SizedBox(height: PiumaSpace.s12),
          UnsubscribeMailPreview(info: info),
          const SizedBox(height: PiumaSpace.s24),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              PiumaButton(
                label: l.cancel,
                kind: PiumaButtonKind.secondary,
                onPressed: () => Navigator.of(context).pop(false),
              ),
              const SizedBox(width: PiumaSpace.s8),
              PiumaButton(
                label: l.unsubscribeConfirm,
                onPressed: () => Navigator.of(context).pop(true),
              ),
            ],
          ),
        ],
      );
    },
  );
  return send ?? false;
}

/// An issue's cover picture (`ImagesToApprove` section 3): its first
/// photo, only from a sender whose images may load. No space is reserved
/// until an image is available.
class NewsletterPicture extends StatefulWidget {
  const NewsletterPicture({
    super.key,
    required this.source,
    required this.row,
    required this.radius,
    this.width,
    this.height,
    this.left = 0,
    this.right = 0,
    this.bottom = 0,
  });

  final MailSource source;
  final MailRow row;
  final double radius;
  final double? width;
  final double? height;
  final double left;
  final double right;
  final double bottom;

  @override
  State<NewsletterPicture> createState() => _NewsletterPictureState();
}

class _NewsletterPictureState extends State<NewsletterPicture> {
  late Future<Uint8List?> _bytes = _load();
  StreamSubscription<void>? _changes;

  @override
  void initState() {
    super.initState();
    _listen();
  }

  void _listen() {
    _changes = widget.source.changes.listen((_) {
      if (mounted) {
        setState(() {
          _bytes = _load();
        });
      }
    });
  }

  @override
  void dispose() {
    _changes?.cancel();
    super.dispose();
  }

  // Asked each time it shows, so a sender no longer trusted loses it;
  // the picture itself comes from the shared cache.
  Future<Uint8List?> _load() async {
    final url = await widget.source.newsletterCover(widget.row);
    if (url == null) return null;
    final bytes = await RemoteImages(
      widget.source,
      message: imageBudgetKey(widget.row),
    ).get(url);
    return bytes.isEmpty ? null : bytes;
  }

  @override
  void didUpdateWidget(NewsletterPicture old) {
    super.didUpdateWidget(old);
    if (old.source != widget.source) {
      _changes?.cancel();
      _listen();
    }
    if (old.source != widget.source || old.row.key != widget.row.key) {
      _bytes = _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    return FutureBuilder<Uint8List?>(
      future: _bytes,
      builder: (context, snap) {
        final bytes = snap.data;
        if (bytes == null) return const SizedBox.shrink();
        return Image.memory(
          bytes,
          width: widget.width,
          height: widget.height,
          fit: BoxFit.cover,
          gaplessPlayback: true,
          filterQuality: FilterQuality.medium,
          errorBuilder: (_, _, _) => const SizedBox.shrink(),
          frameBuilder: (context, child, frame, synchronous) {
            if (frame == null) return const SizedBox.shrink();
            return Padding(
              padding: EdgeInsetsDirectional.only(
                start: widget.left,
                end: widget.right,
                bottom: widget.bottom,
              ),
              child: ClipRRect(
                borderRadius: BorderRadius.circular(widget.radius),
                child: TweenAnimationBuilder<double>(
                  tween: Tween(begin: 0, end: 1),
                  duration: reduceMotion(context)
                      ? Duration.zero
                      : PiumaMotion.enter,
                  curve: PiumaMotion.curve,
                  builder: (_, opacity, child) =>
                      Opacity(opacity: opacity, child: child),
                  child: child,
                ),
              ),
            );
          },
        );
      },
    );
  }
}
