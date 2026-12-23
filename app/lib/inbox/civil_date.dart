/// Days as the calendar counts them. A day is not always 24 hours: where
/// clocks change, one has 23 and one 25, so days are never added or
/// subtracted as a [Duration].
library;

/// Midnight of the day [days] after [t]'s (before it, when negative), in
/// [t]'s own time.
DateTime civilDay(DateTime t, [int days = 0]) => t.isUtc
    ? DateTime.utc(t.year, t.month, t.day + days)
    : DateTime(t.year, t.month, t.day + days);

/// How many days [day] is before [today] on the calendar: 0 the same day,
/// 1 the day before, whatever the clocks did in between.
int civilDaysBetween(DateTime day, DateTime today) => DateTime.utc(
  today.year,
  today.month,
  today.day,
).difference(DateTime.utc(day.year, day.month, day.day)).inDays;
