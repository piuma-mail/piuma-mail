import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';
import 'package:piuma_mail/design/motion.dart';
import 'package:piuma_mail/inbox/attachments.dart';
import 'package:piuma_mail/inbox/invite_card.dart';
import 'package:piuma_mail/inbox/newsletters.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/settings/account_page.dart';
import 'package:piuma_mail/settings/away_page.dart';
import 'package:piuma_mail/settings/transfer_page.dart';
import 'package:piuma_mail/widgets/button.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// Every control of [page] takes a tap on 48 pixels of height, apart from
/// the app's own buttons, whose sizes are the design system's.
Future<void> _check(
  WidgetTester tester,
  Widget page, {
  required bool phone,
  int least = 1,
}) async {
  tester.view.physicalSize = phone
      ? const Size(390, 2400)
      : const Size(1180, 2400);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    PiumaApp(
      key: UniqueKey(),
      home: (_, _) => Scaffold(body: page),
    ),
  );
  await tester.pumpAndSettle();
  await tester.pump(const Duration(seconds: 1));
  await tester.pumpAndSettle();
  var seen = 0;
  for (final e in find.byType(PiumaPressable).evaluate()) {
    if (e.findAncestorWidgetOfExactType<PiumaButton>() != null) continue;
    seen++;
    final label = (e.widget as PiumaPressable).semanticLabel;
    expect(
      e.size!.height,
      greaterThanOrEqualTo(48),
      reason: '${page.runtimeType}: $label ${e.size}',
    );
  }
  expect(seen, greaterThanOrEqualTo(least), reason: '${page.runtimeType}');
}

void main() {
  setUpAll(() => initializeDateFormatting('en'));

  for (final phone in [false, true]) {
    testWidgets('pages take a tap on 48 pixels: '
        '${phone ? 'phone' : 'desktop'}', (tester) async {
      final source = DemoMailSource(now: _now);
      // No calendar to put an event in: an invite links to Google's.
      final unconnected = DemoMailSource(now: _now)..connectedCalendars = [];
      final work = source.accounts.firstWhere((a) => a.name == 'Work');
      final letter = (await source.newsletters(0, 1)).first.row;
      final invite = MailInvite(
        method: InviteMethod.request,
        uid: 'x',
        summary: 'Dinner',
        start: DateTime(2026, 10, 23, 20, 30),
        end: DateTime(2026, 10, 23, 22, 30),
        organizer: const InvitePerson(
          name: 'Giulia',
          email: 'giulia@example.com',
        ),
      );
      final pages = <(Widget, int)>[
        if (phone) ...[
          (
            PhoneAttachments(
              source: source,
              now: () => _now,
              onBack: () {},
              onOpen: (_) {},
              onToast: (_) {},
            ),
            6,
          ),
          (
            PhoneNewsletters(
              source: source,
              now: () => _now,
              onBack: () {},
              onOpen: (_) {},
            ),
            3,
          ),
        ] else ...[
          (
            AttachmentBoard(
              source: source,
              now: () => _now,
              onOpen: (_) {},
              onToast: (_) {},
            ),
            6,
          ),
          (
            NewsletterPane(
              source: source,
              row: letter,
              now: () => _now,
              onReadLater: (_) {},
              onToast: (_) {},
              onBack: () {},
            ),
            1,
          ),
        ],
        (
          SingleChildScrollView(
            child: InviteCard(invite: invite, source: unconnected, row: letter),
          ),
          // Yes, Maybe, No and the link.
          4,
        ),
        (
          SingleChildScrollView(
            child: AccountPage(
              source: source,
              account: work,
              onBack: () {},
              backLabel: 'Accounts',
              onSignature: (_) {},
              onAway: () {},
              phone: phone,
              now: () => _now,
            ),
          ),
          10,
        ),
        (
          SingleChildScrollView(
            child: AwayPage(
              source: source,
              account: work,
              onBack: () {},
              phone: phone,
              now: () => _now,
            ),
          ),
          3,
        ),
        (
          SingleChildScrollView(
            child: TransferPage(source: source, phone: phone),
          ),
          2,
        ),
      ];
      for (final (page, least) in pages) {
        await _check(tester, page, phone: phone, least: least);
        if (least == 4) {
          final link = find.byWidgetPredicate(
            (w) =>
                w is PiumaPressable &&
                w.semanticLabel == 'Add to Google Calendar',
          );
          expect(tester.getSize(link).height, greaterThanOrEqualTo(48));
        }
      }
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 5));
    });
  }
}
