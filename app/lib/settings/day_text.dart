import 'package:intl/intl.dart';

/// Days as Settings and the away message write them. English keeps the
/// mockups' order ("Mon 27 Oct"); every other language has its own, with
/// the stops and prepositions it needs ("3. November", "3 de noviembre").
bool _english(String locale) => locale.startsWith('en');

/// "Mon 27 Oct".
String shortWeekday(DateTime day, String locale) =>
    (_english(locale)
            ? DateFormat('EEE d MMM', locale)
            : DateFormat.MMMEd(locale))
        .format(day);

/// "27 Oct".
String shortDay(DateTime day, String locale) =>
    (_english(locale) ? DateFormat('d MMM', locale) : DateFormat.MMMd(locale))
        .format(day);

/// "27 October".
String longDay(DateTime day, String locale) =>
    (_english(locale) ? DateFormat('d MMMM', locale) : DateFormat.MMMMd(locale))
        .format(day);

/// "Monday 27 October".
String longWeekday(DateTime day, String locale) =>
    (_english(locale)
            ? DateFormat('EEEE d MMMM', locale)
            : DateFormat.MMMMEEEEd(locale))
        .format(day);
