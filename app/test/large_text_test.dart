import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/design/look.dart';
import 'package:piuma_mail/inbox/labels.dart';
import 'package:piuma_mail/inbox/message_list.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';

final _now = DateTime(2026, 10, 28, 10);

MailRow _mail(
  int uid, {
  String from = 'Giulia Romano',
  String subject = 'Dinner on Friday?',
  List<String> labels = const [],
  int messages = 1,
  int hours = 1,
}) => MailRow(
  accountId: 1,
  mailbox: 'INBOX',
  uid: uid,
  fromName: from,
  fromEmail: '${from.split(' ').first.toLowerCase()}@example.org',
  subject: subject,
  preview:
      'I booked Osteria del Ponte for eight, and there is room for '
      'everyone who said yes. Could you bring the new board game along?',
  receivedAt: _now.subtract(Duration(hours: hours, minutes: uid)),
  seen: false,
  labels: labels,
  messages: messages,
);

class _Source extends DemoMailSource {
  _Source() : super(now: _now, labels: true);

  final rows = [
    _mail(1),
    _mail(2, messages: 4),
    _mail(3, labels: const ['work', 'family']),
    // Two that fold into one line of notices.
    _mail(4, from: 'WordPress', subject: 'Plugins updated'),
    _mail(5, from: 'WordPress', subject: 'Plugins updated'),
    _mail(6, from: 'Luca Bianchi', hours: 24),
  ];

  @override
  bool byPerson(MailRow row) => row.fromName != 'WordPress';

  @override
  Future<List<MailRow>> page(
    int offset,
    int limit, {
    MailFolder folder = MailFolder.inbox,
    int? account,
    String? mailbox,
    InboxTab? tab,
    bool unread = false,
    GroupScope? group,
  }) async => rows.skip(offset).take(limit).toList();

  @override
  Future<List<int>> countsBetween(
    List<DateTime> edges, {
    MailFolder folder = MailFolder.inbox,
    int? account,
    String? mailbox,
    InboxTab? tab,
    bool unread = false,
    GroupScope? group,
  }) async => [
    for (var i = 0; i < edges.length - 1; i++)
      rows
          .where(
            (r) =>
                r.receivedAt.isBefore(edges[i]) &&
                !r.receivedAt.isBefore(edges[i + 1]),
          )
          .length,
  ];
}

const _labels = [
  MailLabel(id: 1, keyword: 'work', name: 'Work', color: 'amber'),
  MailLabel(id: 2, keyword: 'family', name: 'Family', color: 'teal'),
];

/// The list alone, [width] wide and tall enough for every row.
Future<void> _pump(
  WidgetTester tester, {
  required bool phone,
  required double scale,
  MailFolder folder = MailFolder.inbox,
  Appearance look = const Appearance(),
}) async {
  tester.view.physicalSize = Size(phone ? 390 : 420, 3000);
  tester.view.devicePixelRatio = 1;
  tester.platformDispatcher.textScaleFactorTestValue = scale;
  addTearDown(tester.view.reset);
  addTearDown(tester.platformDispatcher.clearAllTestValues);
  await tester.pumpWidget(
    PiumaApp(
      key: UniqueKey(),
      appearance: look,
      home: (_, _) => Material(
        child: LabelScope(
          labels: _labels,
          child: MessageList(
            source: _Source(),
            selected: null,
            onSelect: (_) {},
            now: () => _now,
            phone: phone,
            folder: folder,
            tab: folder == MailFolder.inbox ? InboxTab.notifications : null,
          ),
        ),
      ),
    ),
  );
  await tester.pump(const Duration(seconds: 1));
  await tester.pumpAndSettle();
}

/// Nothing inside a row may be drawn outside it, nor a header under the
/// row that follows.
void _expectWhole(WidgetTester tester, String why) {
  expect(tester.takeException(), isNull, reason: why);
  for (final row in find.byType(InboxRowTile).evaluate()) {
    final box = tester.getRect(find.byElementPredicate((e) => e == row));
    for (final text
        in find
            .descendant(
              of: find.byElementPredicate((e) => e == row),
              matching: find.byType(RichText),
            )
            .evaluate()) {
      final rect = tester.getRect(find.byElementPredicate((e) => e == text));
      expect(rect.bottom, lessThanOrEqualTo(box.bottom), reason: why);
    }
  }
  for (final name in ['TODAY', 'YESTERDAY']) {
    final text = find.text(name);
    if (text.evaluate().isEmpty) continue;
    final paragraph = tester.renderObject<RenderBox>(
      find.descendant(of: text, matching: find.byType(RichText)),
    );
    expect(
      paragraph.size.height,
      greaterThanOrEqualTo(
        paragraph.getMinIntrinsicHeight(paragraph.size.width),
      ),
      reason: '$why, $name',
    );
  }
}

void main() {
  for (final phone in [true, false]) {
    final where = phone ? 'phone' : 'desktop';
    testWidgets('rows hold larger text on the $where', (tester) async {
      for (final scale in [1.0, 1.05, 1.15, 1.3, 1.5, 1.7, 2.0, 3.0]) {
        await _pump(tester, phone: phone, scale: scale);
        expect(find.byType(InboxRowTile), findsNWidgets(5));
        expect(find.byType(LabelPill), findsNWidgets(2));
        _expectWhole(tester, '$where ×$scale');
        // The folded notices, opened.
        await tester.tap(find.text('Show'));
        await tester.pumpAndSettle();
        expect(find.byType(InboxRowTile), findsNWidgets(7));
        _expectWhole(tester, '$where ×$scale, notices open');
      }
    });

    testWidgets('compact rows with one line hold it too on the $where', (
      tester,
    ) async {
      for (final scale in [1.0, 1.15, 1.3, 2.0]) {
        await _pump(
          tester,
          phone: phone,
          scale: scale,
          look: const Appearance(compact: true, previewLines: 1),
        );
        _expectWhole(tester, '$where ×$scale, compact');
        await _pump(
          tester,
          phone: phone,
          scale: scale,
          folder: MailFolder.waiting,
        );
        _expectWhole(tester, '$where ×$scale, waiting');
      }
    });
  }

  testWidgets('label pills grow with their text', (tester) async {
    await _pump(tester, phone: true, scale: 2);
    final pill = find.byType(LabelPill).first;
    final text = tester.renderObject<RenderBox>(
      find.descendant(of: pill, matching: find.byType(RichText)),
    );
    expect(
      text.size.height,
      greaterThanOrEqualTo(text.getMinIntrinsicHeight(text.size.width)),
    );
  });

  testWidgets('the rows follow when the text size changes', (tester) async {
    await _pump(tester, phone: true, scale: 1);
    final before = tester.getSize(find.byType(InboxRowTile).first).height;
    expect(before, rowExtent(const Appearance()));
    tester.platformDispatcher.textScaleFactorTestValue = 1.5;
    await tester.pumpAndSettle();
    expect(
      tester.getSize(find.byType(InboxRowTile).first).height,
      greaterThan(before),
    );
    _expectWhole(tester, 'after the change');
  });
}
