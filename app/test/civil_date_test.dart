import 'dart:ffi';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';
import 'package:piuma_mail/inbox/attachments.dart';
import 'package:piuma_mail/inbox/civil_date.dart';
import 'package:piuma_mail/inbox/found_date.dart';
import 'package:piuma_mail/inbox/invite_card.dart';
import 'package:piuma_mail/inbox/newsletters.dart';
import 'package:piuma_mail/inbox/sections.dart';
import 'package:piuma_mail/l10n/app_localizations_en.dart';
import 'package:piuma_mail/mail/mail_source.dart';

/// Runs [body] with this process's clock set in [zone]: the days clocks
/// change exist only in the zones that change them.
void _in(String zone, void Function() body) {
  final c = DynamicLibrary.process();
  final malloc = c
      .lookupFunction<
        Pointer<Uint8> Function(Size),
        Pointer<Uint8> Function(int)
      >('malloc');
  final free = c
      .lookupFunction<
        Void Function(Pointer<Uint8>),
        void Function(Pointer<Uint8>)
      >('free');
  final setenv = c
      .lookupFunction<
        Int Function(Pointer<Uint8>, Pointer<Uint8>, Int),
        int Function(Pointer<Uint8>, Pointer<Uint8>, int)
      >('setenv');
  final unsetenv = c
      .lookupFunction<
        Int Function(Pointer<Uint8>),
        int Function(Pointer<Uint8>)
      >('unsetenv');
  final tzset = c.lookupFunction<Void Function(), void Function()>('tzset');
  Pointer<Uint8> text(String s) {
    final p = malloc(s.length + 1);
    p.asTypedList(s.length + 1).setAll(0, [...s.codeUnits, 0]);
    return p;
  }

  final name = text('TZ');
  void set(String? zone) {
    if (zone == null) {
      unsetenv(name);
    } else {
      final value = text(zone);
      setenv(name, value, 1);
      free(value);
    }
    tzset();
  }

  final before = Platform.environment['TZ'];
  set(zone);
  try {
    body();
  } finally {
    set(before);
    free(name);
  }
}

/// How long the day [d] lasts here.
Duration _length(DateTime d) =>
    DateTime(d.year, d.month, d.day + 1).difference(d);

void main() {
  final l = AppLocalizationsEn();
  setUpAll(() => initializeDateFormatting('en'));

  /// What a day that isn't 24 hours must not change: its neighbors keep
  /// their names, and the edges stay at midnight.
  void neighbors(DateTime change, Duration length) {
    expect(_length(change), length, reason: 'the zone changes its clocks');
    final before = DateTime(change.year, change.month, change.day - 1, 23, 30);
    final early = DateTime(change.year, change.month, change.day, 0, 10);
    final late = DateTime(change.year, change.month, change.day, 23, 50);
    final next = DateTime(change.year, change.month, change.day + 1, 0, 5);
    final afterNext = DateTime(change.year, change.month, change.day + 2, 8);

    expect(civilDaysBetween(early, late), 0);
    expect(civilDaysBetween(late, early), 0);
    expect(civilDaysBetween(before, late), 1);
    expect(civilDaysBetween(before, early), 1);
    expect(civilDaysBetween(early, next), 1);
    expect(civilDaysBetween(late, next), 1);
    expect(civilDaysBetween(before, next), 2);
    expect(civilDaysBetween(early, afterNext), 2);
    expect(civilDaysBetween(next, late), -1);

    // On the day itself, and the day after it.
    for (final now in [late, next]) {
      final today = DateTime(now.year, now.month, now.day);
      final yesterday = DateTime(now.year, now.month, now.day - 1);
      expect(civilDay(now), today);
      expect(civilDay(now, -1), yesterday);
      expect(SectionPlan(now, l, 'en').edges.sublist(1, 3), [today, yesterday]);
    }
    // Two days before is a weekday, not the hour yesterday's rows show.
    final twoBefore = DateTime(change.year, change.month, change.day - 1, 9);
    expect(rowTime(early, next, 'en'), '00:10');
    expect(rowTime(twoBefore, next, 'en'), isNot('09:00'));
    // A week before is a date.
    final week = DateTime(change.year, change.month, change.day - 6, 9);
    expect(rowTime(week, next, 'en'), matches(RegExp(r'^[A-Z][a-z]+ \d+$')));
  }

  group('days', () {
    const short = Duration(hours: 23), long = Duration(hours: 25);

    test('23 hours: Rome springs forward', () {
      _in('Europe/Rome', () => neighbors(DateTime(2026, 3, 29), short));
    });
    test('25 hours: Rome falls back', () {
      _in('Europe/Rome', () => neighbors(DateTime(2026, 10, 25), long));
    });
    test('23 hours: New York springs forward', () {
      _in('America/New_York', () => neighbors(DateTime(2026, 3, 8), short));
    });
    test('25 hours: New York falls back', () {
      _in('America/New_York', () => neighbors(DateTime(2026, 11, 1), long));
    });
    test('a found date a week ahead is a date, across a change', () {
      _in('Europe/Rome', () {
        String when(int day) => FoundDateChip.when(
          DateTime(2026, 4, day, 10),
          DateTime(2026, 3, 27, 9),
          'en',
        );
        expect(when(2), 'Thursday 10:00');
        expect(when(3), 'Apr 3 10:00');
      });
    });
    // The week and the month hold a change too.
    test('the week and the month start at midnight around a change', () {
      _in('Europe/Rome', () {
        // Tuesday, March 31: the week starts Monday, right after the change.
        final plan = SectionPlan(DateTime(2026, 3, 31, 0, 20), l, 'en');
        expect(plan.edges.sublist(1, 5), [
          DateTime(2026, 3, 31),
          DateTime(2026, 3, 30),
          DateTime(2026, 3, 30),
          DateTime(2026, 3),
        ]);
      });
    });
  }, skip: Platform.isWindows ? 'needs setenv and tzset' : false);

  test('days across the end of a year, and in UTC', () {
    expect(civilDaysBetween(DateTime(2025, 12, 31, 23), DateTime(2026)), 1);
    expect(
      civilDay(DateTime.utc(2026, 1, 1, 5), -1),
      DateTime.utc(2025, 12, 31),
    );
  });

  test('files, newsletters and all-day invites keep their day', () {
    _in('Europe/Rome', () {
      // Monday, right after the 23-hour Sunday.
      final now = DateTime(2026, 3, 30, 9);
      final saturday = DateTime(2026, 3, 28, 23);
      final sunday = DateTime(2026, 3, 29, 0, 10);
      expect(fileWhen(l, sunday, now, 'en'), l.dayYesterday);
      expect(newsletterDay(l, sunday, now, 'en'), l.dayYesterday);
      expect(fileWhen(l, saturday, now, 'en'), 'Sat');
      expect(newsletterDay(l, saturday, now, 'en'), 'Sat');

      // The 25-hour Sunday, all day, without an end of its own.
      final day = DateTime(2026, 10, 25);
      final url = googleCalendarTemplateUrl(
        MailInvite(
          method: InviteMethod.request,
          uid: 'x',
          summary: 'Open day',
          start: day,
          end: day,
          allDay: true,
        ),
      );
      expect(url.queryParameters['dates'], '20261025/20261026');
    });
  }, skip: Platform.isWindows ? 'needs setenv and tzset' : false);
}
