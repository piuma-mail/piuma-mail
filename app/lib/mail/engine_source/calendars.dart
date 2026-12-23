part of '../engine_source.dart';

/// Calendars, the dates found in mail, and when the person is busy.
mixin _EngineCalendars on MailSource {
  static CalendarSource _source(cal.CalendarSourceInfo s) => CalendarSource(
    id: s.id,
    kind: switch (s.kind) {
      cal.CalendarKind.calDav => CalendarKind.calDav,
      cal.CalendarKind.ics => CalendarKind.ics,
    },
    name: s.name,
    detail: s.detail,
    accountId: s.accountId,
    updatesEvery: s.updatesEvery == null
        ? null
        : Duration(seconds: s.updatesEvery!),
    server: s.server,
    problem: switch (s.problem) {
      null => null,
      cal.CalendarProblem.signIn => CalendarProblem.signIn,
      cal.CalendarProblem.untrusted => CalendarProblem.untrusted,
      cal.CalendarProblem.unreachable => CalendarProblem.unreachable,
      cal.CalendarProblem.other => CalendarProblem.other,
    },
    calendars: [
      for (final c in s.calendars)
        MailCalendar(
          id: c.id,
          name: c.name,
          color: c.color == null ? null : _parseColor(c.color!),
          readOnly: c.readOnly,
          availability: c.availability,
        ),
    ],
  );

  @override
  Future<List<CalendarSource>> calendarSources() async =>
      cal.calendarSources().map(_source).toList();

  @override
  Future<List<CalendarSuggestion>> calendarSuggestions() async => [
    for (final s in cal.calendarSuggestions())
      CalendarSuggestion(accountId: s.accountId, email: s.email),
  ];

  @override
  Future<CalendarSource> connectCalDav(
    String address, {
    String username = '',
    required String password,
  }) async {
    try {
      final s = await cal.connectCaldav(
        address: address,
        username: username,
        password: password,
      );
      await AndroidPasswords.saveKey('calendar-${s.id}', password);
      return _source(s);
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<CalendarSource> connectAccountCalendar(int accountId) async {
    try {
      return _source(await cal.connectAccountCalendar(accountId: accountId));
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<CalendarSource> subscribeCalendar(String url) async {
    try {
      return _source(await cal.subscribeCalendar(url: url));
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<void> disconnectCalendar(int sourceId) =>
      cal.disconnectCalendar(sourceId: sourceId);

  @override
  Future<void> setCalendarAvailability(int calendarId, bool on) =>
      cal.setCalendarAvailability(calendarId: calendarId, on_: on);

  @override
  Future<CalendarPrefs> calendarPrefs() async {
    final p = cal.calendarPrefs();
    return CalendarPrefs(
      defaultCalendar: p.defaultCalendar,
      checkConflicts: p.checkConflicts,
      findDates: p.findDates,
    );
  }

  @override
  Future<void> setDefaultCalendar(int calendarId) =>
      cal.setDefaultCalendar(calendarId: calendarId);

  @override
  Future<void> setCheckConflicts(bool on) => cal.setCheckConflicts(on_: on);

  @override
  Future<void> setFindDates(bool on) => cal.setFindDates(on_: on);

  @override
  Future<String> addFoundDate(MailRow row, FoundDate date) => cal.addFoundDate(
    uid: date.uid,
    summary: row.subject,
    start: date.at.millisecondsSinceEpoch ~/ 1000,
  );

  @override
  Future<List<BusyTime>> busyBetween(DateTime start, DateTime end) async =>
      (await busyWindow(start, end)).events;

  @override
  Future<({List<BusyTime> events, bool uncertain})> busyWindow(
    DateTime start,
    DateTime end,
  ) async {
    final res = await cal.busyBetween(
      start: start.millisecondsSinceEpoch ~/ 1000,
      end: end.millisecondsSinceEpoch ~/ 1000,
    );
    // A floating or all-day time is the wall clock where the person is.
    DateTime at(int unix, bool floating) {
      final t = DateTime.fromMillisecondsSinceEpoch(unix * 1000, isUtc: true);
      return floating
          ? DateTime(t.year, t.month, t.day, t.hour, t.minute, t.second)
          : t.toLocal();
    }

    final events = [
      for (final b in res.events)
        BusyTime(
          uid: b.uid,
          summary: b.summary,
          start: at(b.start, b.floating || b.allDay),
          end: at(b.end, b.floating || b.allDay),
          allDay: b.allDay,
          calendar: b.calendar,
          color: b.color == null ? null : _parseColor(b.color!),
        ),
    ].where((b) => b.overlaps(start, end)).toList();
    return (events: events, uncertain: res.uncertain);
  }
}
