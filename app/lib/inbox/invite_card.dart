import 'package:flutter/material.dart';
import 'package:intl/intl.dart';

import '../design/icons.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import 'civil_date.dart';
import 'message_list.dart' show initials;
import '../widgets/bidi.dart';
import '../widgets/links.dart' show openExternalLink;

/// Builds a "Add to Google Calendar" template URL for [invite], properly
/// URL-encoded with title, UTC (or all-day) dates, location, and details.
Uri googleCalendarTemplateUrl(MailInvite invite, {String? details}) {
  String pad2(int n) => n.toString().padLeft(2, '0');
  String pad4(int n) => n.toString().padLeft(4, '0');
  String formatUtc(DateTime dt) {
    final u = dt.toUtc();
    return '${pad4(u.year)}${pad2(u.month)}${pad2(u.day)}'
        'T${pad2(u.hour)}${pad2(u.minute)}${pad2(u.second)}Z';
  }

  String formatDate(DateTime dt) =>
      '${pad4(dt.year)}${pad2(dt.month)}${pad2(dt.day)}';

  final String dates;
  if (invite.allDay) {
    final end = invite.end.isAfter(invite.start)
        ? invite.end
        : civilDay(invite.start, 1);
    dates = '${formatDate(invite.start)}/${formatDate(end)}';
  } else {
    final end = invite.end.isAfter(invite.start) ? invite.end : invite.start;
    dates = '${formatUtc(invite.start)}/${formatUtc(end)}';
  }

  final note =
      details ??
      (invite.organizer != null && invite.organizer!.label.isNotEmpty
          ? invite.organizer!.label
          : '');
  final rrule = invite.rrule?.trim();
  final params = <String, String>{
    'action': 'TEMPLATE',
    'text': invite.summary,
    'dates': dates,
    if (invite.location.isNotEmpty) 'location': invite.location,
    if (note.isNotEmpty) 'details': note,
    if (rrule != null && rrule.isNotEmpty) 'recur': 'RRULE:$rrule',
  };
  return Uri.https('calendar.google.com', '/calendar/render', params);
}

/// True when [accountId] is a Gmail / Google account (either signed in with
/// Google OAuth or using a `@gmail.com` / `@googlemail.com` address).
bool isGoogleMailAccount(MailSource source, int accountId) {
  if (source.accountOAuth(accountId) == 'google') return true;
  final account = source.accounts.where((a) => a.id == accountId).firstOrNull;
  if (account == null) return false;
  final at = account.email.lastIndexOf('@');
  if (at < 0) return false;
  final domain = account.email.substring(at + 1).trim().toLowerCase();
  return domain == 'gmail.com' || domain == 'googlemail.com';
}

/// The invite a message carries, as in `PhoneInvite`: the date tile, what
/// and when, who is invited, and Yes, Maybe and No. The answer goes to the
/// organizer by email; Piuma keeps no calendar of its own.
class InviteCard extends StatefulWidget {
  const InviteCard({
    super.key,
    required this.invite,
    required this.source,
    required this.row,
  });

  final MailInvite invite;
  final MailSource source;

  /// The message it came in.
  final MailRow row;

  @override
  State<InviteCard> createState() => _InviteCardState();
}

class _InviteCardState extends State<InviteCard> {
  late InviteAnswer? _answer = widget.invite.answer;

  /// Answered while the card was open: the line under says who gets it.
  bool _answeredHere = false;

  /// The answer waits in the outbox.
  bool _queued = false;
  bool _failed = false;

  /// The calendar the accepted event went in.
  String? _addedTo;

  /// What else is in your calendars around it; null without connected
  /// calendars, or with conflict checks off.
  List<BusyTime>? _busy;

  /// True when at least one availability-enabled calendar source failed to
  /// load or refresh: never claim "Free · no conflicts".
  bool _calendarUncertain = false;

  /// Whether at least one writable CalDAV calendar is connected.
  bool _hasWritableCalendar = true;

  @override
  void initState() {
    super.initState();
    _loadBusy();
  }

  Future<void> _loadBusy() async {
    final i = widget.invite;
    try {
      final sources = await widget.source.calendarSources();
      final hasWritable = sources.any(
        (s) => s.calendars.any((c) => !c.readOnly),
      );
      if (mounted) {
        setState(() => _hasWritableCalendar = hasWritable);
      }
      if (i.allDay || !i.answerable) return;
      final prefs = await widget.source.calendarPrefs();
      if (!prefs.checkConflicts) return;
      if (!sources.any((s) => s.calendars.any((c) => c.availability))) return;
      final (from, to) = _Timeline.window(i);
      try {
        final window = await widget.source.busyWindow(from, to);
        // Re-read sources after busyWindow so any refresh error recorded
        // during the check is also reflected truthfully.
        final after = await widget.source.calendarSources();
        final uncertain =
            window.uncertain ||
            after.any(
              (s) =>
                  s.problem != null && s.calendars.any((c) => c.availability),
            );
        if (mounted) {
          setState(() {
            _calendarUncertain = uncertain;
            _busy = [
              for (final b in window.events)
                if (b.uid.isEmpty || b.uid != i.uid)
                  if (!b.allDay) b,
            ];
          });
        }
      } catch (_) {
        if (mounted) {
          setState(() {
            _calendarUncertain = true;
            _busy = const [];
          });
        }
      }
    } catch (_) {
      // No availability then: the invite still works by email.
    }
  }

  Future<void> _pick(InviteAnswer answer) async {
    if (answer == _answer) return;
    final l = AppLocalizations.of(context);
    final before = _answer;
    setState(() {
      _answer = answer;
      _answeredHere = true;
      _failed = false;
    });
    final invite = widget.invite;
    final account = widget.source.accounts
        .where((a) => a.id == widget.row.accountId)
        .firstOrNull;
    final me = account == null
        ? ''
        : account.senderName.isNotEmpty
        ? account.senderName
        : account.email;
    final summary = invite.summary;
    try {
      final sent = await widget.source.answerInvite(
        widget.row,
        answer,
        subject: switch (answer) {
          InviteAnswer.accepted => l.inviteSubjectAccepted(summary),
          InviteAnswer.tentative => l.inviteSubjectTentative(summary),
          InviteAnswer.declined => l.inviteSubjectDeclined(summary),
        },
        text: switch (answer) {
          InviteAnswer.accepted => l.inviteTextAccepted(bidiArg(context, me)),
          InviteAnswer.tentative => l.inviteTextTentative(bidiArg(context, me)),
          InviteAnswer.declined => l.inviteTextDeclined(bidiArg(context, me)),
        },
      );
      if (mounted) {
        setState(() {
          _queued = sent.queued;
          _addedTo = sent.addedTo;
        });
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _answer = before;
        _answeredHere = false;
        _failed = true;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final i = widget.invite;
    final when = _when(context, i);
    final cancelled = i.method == InviteMethod.cancel;
    final where = [
      when,
      if (i.location.isNotEmpty) i.location,
      if (i.repeats) l.inviteRepeats,
    ].join(' · ');
    final people = i.attendees.isNotEmpty ? i.attendees : [?i.organizer];
    final status = _status(context, i);
    return Semantics(
      container: true,
      label: l.inviteCard(i.summary, when),
      child: Container(
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(
          color: c.bg,
          borderRadius: BorderRadius.circular(PiumaRadius.group),
          border: Border.all(color: c.line),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                _DateTile(day: i.start, locale: locale, faded: cancelled),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        i.summary,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: PiumaFontSize.large,
                          height: 1.35,
                          fontWeight: FontWeight.w600,
                          letterSpacing: -0.16,
                          color: cancelled ? c.muted : c.fg,
                          decoration: cancelled
                              ? TextDecoration.lineThrough
                              : null,
                        ),
                      ),
                      Text(
                        where,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: PiumaFontSize.medium,
                          height: 1.35,
                          color: c.muted,
                        ),
                      ),
                      if (people.isNotEmpty) ...[
                        const SizedBox(height: 6),
                        _People(people: people),
                      ],
                    ],
                  ),
                ),
              ],
            ),
            if (_busy case final busy?) ...[
              const SizedBox(height: 12),
              _Timeline(invite: i, busy: busy, uncertain: _calendarUncertain),
            ],
            if (i.answerable) ...[
              SizedBox(height: _busy == null ? 14 : 10),
              _Answers(answer: _answer, onPick: _pick),
            ],
            if (status != null) ...[const SizedBox(height: 12), status],
            if (!cancelled &&
                i.method != InviteMethod.reply &&
                _addedTo == null &&
                (isGoogleMailAccount(widget.source, widget.row.accountId) ||
                    !_hasWritableCalendar)) ...[
              Align(
                alignment: AlignmentDirectional.centerStart,
                child: PiumaPressable(
                  onTap: () => openExternalLink(googleCalendarTemplateUrl(i)),
                  semanticLabel: l.inviteAddToGoogleCalendar,
                  target: PiumaTouch.target,
                  child: ExcludeSemantics(
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        PiumaIconView(
                          PiumaIcon.calendar,
                          size: 14,
                          color: c.accentText,
                        ),
                        const SizedBox(width: 6),
                        Text(
                          l.inviteAddToGoogleCalendar,
                          style: PiumaType.small.copyWith(
                            color: c.accentText,
                            fontWeight: FontWeight.w500,
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }

  /// "Fri 20:30–22:30", "All day", "Oct 24 – 26".
  String _when(BuildContext context, MailInvite i) {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final hm = DateFormat('H:mm', locale);
    final day = DateFormat.MMMd(locale);
    final sameDay = DateUtils.isSameDay(i.start, i.end);
    if (i.allDay) {
      final last = civilDay(i.end, -1);
      if (!last.isAfter(i.start) || DateUtils.isSameDay(i.start, last)) {
        return l.inviteAllDay;
      }
      return '${day.format(i.start)} – ${day.format(last)}';
    }
    if (sameDay) return '${hm.format(i.start)}–${hm.format(i.end)}';
    return '${hm.format(i.start)} – ${day.format(i.end)} ${hm.format(i.end)}';
  }

  Widget? _status(BuildContext context, MailInvite i) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final organizer = i.organizer?.label ?? '';
    if (i.method == InviteMethod.cancel) {
      return _Status(
        icon: PiumaIcon.close,
        color: c.danger,
        title: l.inviteCancelled,
      );
    }
    if (i.method == InviteMethod.reply) {
      final who = i.attendees.where((a) => a.answer != null).firstOrNull;
      if (who == null) return null;
      return _Status(
        icon: who.answer == InviteAnswer.declined
            ? PiumaIcon.close
            : PiumaIcon.check,
        color: switch (who.answer!) {
          InviteAnswer.accepted => c.ok,
          InviteAnswer.tentative => c.warn,
          InviteAnswer.declined => c.muted,
        },
        title: switch (who.answer!) {
          InviteAnswer.accepted => l.inviteTheyAccepted(
            bidiArg(context, who.label),
          ),
          InviteAnswer.tentative => l.inviteTheyTentative(
            bidiArg(context, who.label),
          ),
          InviteAnswer.declined => l.inviteTheyDeclined(
            bidiArg(context, who.label),
          ),
        },
      );
    }
    if (i.yours && i.method == InviteMethod.request) {
      return _Status(
        icon: PiumaIcon.calendar,
        color: c.muted,
        title: l.inviteYours,
      );
    }
    if (_failed) {
      return _Status(
        icon: PiumaIcon.warning,
        color: c.danger,
        title: l.inviteNotSent,
      );
    }
    final answer = _answer;
    if (answer == null || !i.answerable) return null;
    return _Status(
      key: ValueKey(answer),
      icon: answer == InviteAnswer.declined ? PiumaIcon.close : PiumaIcon.check,
      color: switch (answer) {
        InviteAnswer.accepted => c.ok,
        InviteAnswer.tentative => c.warn,
        InviteAnswer.declined => c.muted,
      },
      title: switch (answer) {
        InviteAnswer.accepted => l.inviteYouAccepted,
        InviteAnswer.tentative => l.inviteYouTentative,
        InviteAnswer.declined => l.inviteYouDeclined,
      },
      detail: !_answeredHere || organizer.isEmpty
          ? null
          : _queued
          ? l.inviteQueued(bidiArg(context, organizer))
          : _addedTo != null && answer != InviteAnswer.declined
          ? l.inviteAddedTo(bidiArg(context, _addedTo!))
          : l.inviteWillGet(bidiArg(context, organizer)),
    );
  }
}

/// The hours around the event, as in `PhoneInvite`: what else is in your
/// calendars as grey blocks, the event in the accent, and whether you are
/// free then.
class _Timeline extends StatelessWidget {
  const _Timeline({
    required this.invite,
    required this.busy,
    this.uncertain = false,
  });

  final MailInvite invite;

  /// Everything around the window; those overlapping the event are
  /// conflicts.
  final List<BusyTime> busy;

  /// True when an enabled calendar source failed to load/refresh.
  final bool uncertain;

  static const _hours = 10;

  /// Ten hours that hold the event, starting a few hours before it.
  static (DateTime, DateTime) window(MailInvite i) {
    final first = (i.start.hour - 4).clamp(0, 24 - _hours);
    final from = DateTime(i.start.year, i.start.month, i.start.day, first);
    return (from, from.add(const Duration(hours: _hours)));
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final (from, to) = window(invite);
    final span = to.difference(from).inSeconds;
    double at(DateTime t) =>
        (t.difference(from).inSeconds / span).clamp(0.0, 1.0);
    final clash = busy
        .where((b) => b.overlaps(invite.start, invite.end))
        .firstOrNull;
    final note = clash != null
        ? l.inviteOverlaps(
            bidiArg(context, clash.summary),
            DateFormat('H:mm', locale).format(clash.start),
          )
        : uncertain
        ? l.inviteCalendarError
        : l.inviteFree;
    final statusColor = clash != null || uncertain ? c.warn : c.ok;
    final mono = TextStyle(
      fontFamily: PiumaFonts.mono,
      fontSize: 11,
      color: c.muted,
    );
    return Semantics(
      container: true,
      label: l.inviteAvailability(note),
      child: ExcludeSemantics(
        child: Container(
          padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
          decoration: BoxDecoration(
            color: c.surface,
            borderRadius: BorderRadius.circular(PiumaRadius.row),
            border: Border.all(color: c.line),
          ),
          child: LayoutBuilder(
            builder: (context, box) {
              final w = box.maxWidth;
              Widget block(
                DateTime start,
                DateTime end, {
                required bool event,
                String label = '',
              }) {
                final left = at(start) * w;
                final width = ((at(end) - at(start)) * w).clamp(4.0, w - left);
                return PositionedDirectional(
                  start: left,
                  top: 3,
                  width: width,
                  height: 16,
                  child: Container(
                    padding: const EdgeInsetsDirectional.only(start: 5),
                    alignment: AlignmentDirectional.centerStart,
                    decoration: BoxDecoration(
                      color: event ? c.accent.withValues(alpha: 0.92) : c.busy,
                      borderRadius: BorderRadius.circular(5),
                      border: event
                          ? Border.all(color: c.surface, width: 2)
                          : null,
                    ),
                    child: event
                        ? null
                        : Text(
                            label,
                            maxLines: 1,
                            overflow: TextOverflow.clip,
                            softWrap: false,
                            style: TextStyle(
                              fontFamily: PiumaFonts.sans,
                              fontSize: 11,
                              color: c.muted,
                            ),
                          ),
                  ),
                );
              }

              final marks = [
                for (var h = from.hour; h < from.hour + _Timeline._hours; h++)
                  if (h % 3 == 0) h,
              ];
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  SizedBox(
                    height: 22,
                    child: Stack(
                      clipBehavior: Clip.none,
                      children: [
                        Positioned(
                          left: 0,
                          right: 0,
                          top: 10,
                          height: 2,
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              color: c.line,
                              borderRadius: BorderRadius.circular(2),
                            ),
                          ),
                        ),
                        for (final b in busy)
                          if (b.overlaps(from, to))
                            block(
                              b.start,
                              b.end,
                              event: false,
                              label: b.summary,
                            ),
                        block(invite.start, invite.end, event: true),
                      ],
                    ),
                  ),
                  const SizedBox(height: 6),
                  SizedBox(
                    height: 12,
                    child: Stack(
                      children: [
                        for (final h in marks)
                          PositionedDirectional(
                            start: (h - from.hour) / _Timeline._hours * w,
                            child: Text('${h % 24}', style: mono),
                          ),
                      ],
                    ),
                  ),
                  const SizedBox(height: 6),
                  Row(
                    children: [
                      Container(
                        width: 6,
                        height: 6,
                        decoration: BoxDecoration(
                          shape: BoxShape.circle,
                          color: statusColor,
                        ),
                      ),
                      const SizedBox(width: 6),
                      Expanded(
                        child: Text(
                          note,
                          style: TextStyle(
                            fontFamily: PiumaFonts.sans,
                            fontSize: PiumaFontSize.label,
                            color: statusColor,
                          ),
                        ),
                      ),
                    ],
                  ),
                ],
              );
            },
          ),
        ),
      ),
    );
  }
}

/// THU · 23 · OCT.
class _DateTile extends StatelessWidget {
  const _DateTile({
    required this.day,
    required this.locale,
    this.faded = false,
  });
  final DateTime day;
  final String locale;
  final bool faded;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return ExcludeSemantics(
      child: Container(
        width: 50,
        clipBehavior: Clip.antiAlias,
        decoration: BoxDecoration(
          color: c.surface,
          borderRadius: BorderRadius.circular(PiumaRadius.row),
        ),
        foregroundDecoration: BoxDecoration(
          borderRadius: BorderRadius.circular(PiumaRadius.row),
          border: Border.all(color: c.line),
        ),
        child: Column(
          children: [
            Container(
              width: double.infinity,
              padding: const EdgeInsets.fromLTRB(0, 4, 0, 3),
              color: faded ? c.muted : c.accent,
              child: Text(
                DateFormat.E(locale).format(day).toUpperCase(),
                textAlign: TextAlign.center,
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 11,
                  height: 1,
                  fontWeight: FontWeight.w600,
                  letterSpacing: 0.8,
                  color: c.onAccent,
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.only(top: 5, bottom: 1),
              child: Text(
                '${day.day}',
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 20,
                  height: 1,
                  fontWeight: FontWeight.w600,
                  letterSpacing: -0.4,
                  color: c.fg,
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.only(bottom: 5),
              child: Text(
                DateFormat.MMM(locale).format(day).toUpperCase(),
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 11,
                  height: 1.2,
                  fontWeight: FontWeight.w500,
                  letterSpacing: 0.6,
                  color: c.muted,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Up to three initials, then "+2", and how many are invited.
class _People extends StatelessWidget {
  const _People({required this.people});
  final List<InvitePerson> people;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final shown = people.take(3).toList();
    final more = people.length - shown.length;
    Widget dot(String text, {bool count = false}) => Container(
      width: 26,
      height: 26,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: c.chip,
        shape: BoxShape.circle,
        border: Border.all(color: c.bg, width: 2),
      ),
      child: Text(
        text,
        style: TextStyle(
          fontFamily: PiumaFonts.sans,
          fontSize: 11,
          fontWeight: FontWeight.w600,
          letterSpacing: -0.2,
          color: count ? c.muted : c.fg,
        ),
      ),
    );
    final dots = [
      for (final p in shown) dot(initials(p.label)),
      if (more > 0) dot('+$more', count: true),
    ];
    return Row(
      children: [
        ExcludeSemantics(
          child: SizedBox(
            width: 26.0 + 21 * (dots.length - 1),
            height: 26,
            child: Stack(
              children: [
                for (final (i, d) in dots.indexed)
                  PositionedDirectional(start: 21.0 * i, child: d),
              ],
            ),
          ),
        ),
        const SizedBox(width: 8),
        Text(
          l.inviteAttendees(people.length),
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: PiumaFontSize.label,
            color: c.muted,
          ),
        ),
      ],
    );
  }
}

/// Yes, Maybe, No: one control, the answer's pill sliding under it.
class _Answers extends StatelessWidget {
  const _Answers({required this.answer, required this.onPick});
  final InviteAnswer? answer;
  final ValueChanged<InviteAnswer> onPick;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final instant = reduceMotion(context);
    const answers = InviteAnswer.values;
    final at = answer == null ? -1 : answers.indexOf(answer!);
    return Semantics(
      container: true,
      label: l.inviteRespond,
      child: Container(
        height: PiumaTouch.target,
        padding: const EdgeInsets.symmetric(horizontal: 3),
        decoration: BoxDecoration(
          color: c.chip,
          borderRadius: BorderRadius.circular(PiumaRadius.row),
        ),
        child: LayoutBuilder(
          builder: (context, box) {
            final third = box.maxWidth / 3;
            return Stack(
              children: [
                AnimatedPositioned(
                  duration: instant ? Duration.zero : PiumaMotion.move,
                  curve: PiumaMotion.curve,
                  left: third * (at < 0 ? 0 : at),
                  top: 3,
                  bottom: 3,
                  width: third,
                  child: AnimatedOpacity(
                    duration: instant ? Duration.zero : PiumaMotion.press,
                    curve: PiumaMotion.curve,
                    opacity: at < 0 ? 0 : 1,
                    child: AnimatedContainer(
                      duration: instant ? Duration.zero : PiumaMotion.press,
                      curve: PiumaMotion.curve,
                      decoration: BoxDecoration(
                        color: answer == InviteAnswer.accepted
                            ? c.accent
                            : c.surface,
                        borderRadius: BorderRadius.circular(PiumaRadius.button),
                        boxShadow: [
                          BoxShadow(
                            color: c.shadow,
                            offset: const Offset(0, 1),
                            blurRadius: 2,
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
                Row(
                  children: [
                    for (final a in answers)
                      Expanded(
                        child: Semantics(
                          selected: a == answer,
                          child: PiumaPressable(
                            onTap: () => onPick(a),
                            semanticLabel: switch (a) {
                              InviteAnswer.accepted => l.inviteYes,
                              InviteAnswer.tentative => l.inviteMaybe,
                              InviteAnswer.declined => l.inviteNo,
                            },
                            child: Center(
                              child: Text(
                                switch (a) {
                                  InviteAnswer.accepted => l.inviteYes,
                                  InviteAnswer.tentative => l.inviteMaybe,
                                  InviteAnswer.declined => l.inviteNo,
                                },
                                style: TextStyle(
                                  fontFamily: PiumaFonts.sans,
                                  fontSize: PiumaFontSize.body,
                                  fontWeight: a == answer
                                      ? FontWeight.w600
                                      : FontWeight.w500,
                                  color: a != answer
                                      ? c.muted
                                      : a == InviteAnswer.accepted
                                      ? c.onAccent
                                      : c.fg,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}

/// "✓ You accepted · Giulia will get your reply".
class _Status extends StatelessWidget {
  const _Status({
    super.key,
    required this.icon,
    required this.color,
    required this.title,
    this.detail,
  });

  final PiumaIcon icon;
  final Color color;
  final String title;
  final String? detail;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      liveRegion: true,
      child: PiumaEnter(
        child: Row(
          children: [
            Container(
              width: 22,
              height: 22,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                border: Border.all(color: color, width: 1.5),
              ),
              child: PiumaIconView(icon, size: 13, color: color),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text.rich(
                TextSpan(
                  children: [
                    TextSpan(
                      text: title,
                      style: const TextStyle(fontWeight: FontWeight.w500),
                    ),
                    if (detail != null)
                      TextSpan(
                        text: ' · $detail',
                        style: TextStyle(color: c.muted),
                      ),
                  ],
                ),
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: PiumaFontSize.medium,
                  height: 1.3,
                  color: c.fg,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
