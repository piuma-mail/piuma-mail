import 'dart:ui' show Color;

import '../design/tokens.g.dart';
import 'mail_source.dart' show MailAccount;

/// The color a new account starts with: the palette's first that none of
/// [accounts] has, or its first once they are all taken.
Color freeAccountColor(Iterable<MailAccount> accounts) {
  final used = {for (final a in accounts) a.color};
  return PiumaAccountColors.all
      .where((c) => !used.contains(c))
      .followedBy(PiumaAccountColors.all)
      .first;
}
