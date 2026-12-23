import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/inbox/attachments.dart';
import 'package:piuma_mail/inbox/newsletters.dart';
import 'package:piuma_mail/inbox/vault.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// Each account has one card, one file and one newsletter, called by its
/// name; every question waits for [answer].
class _Gated extends DemoMailSource {
  _Gated([this.mark = '']) : super(now: _now);

  /// Tells this source's names from another's.
  final String mark;

  final _waiting = <(int?, Completer<void>)>[];
  final _ticks = StreamController<void>.broadcast();

  /// Grows with [change]: what is read after it is called differently.
  int version = 1;

  int get pending => _waiting.length;

  @override
  Stream<void> get changes => _ticks.stream;

  void change() {
    version++;
    _ticks.add(null);
  }

  /// Answers the oldest question about [account], or with [last] the
  /// newest one.
  void answer(int? account, {bool last = false}) {
    final of = _waiting.where((w) => w.$1 == account);
    final w = last ? of.last : of.first;
    _waiting.remove(w);
    w.$2.complete();
  }

  Future<String> _name(int? account) async {
    final name = 'Thing$mark-$account-v$version';
    final gate = Completer<void>();
    _waiting.add((account, gate));
    await gate.future;
    return name;
  }

  MailRow _row(int? account, String name) => MailRow(
    accountId: account ?? 1,
    mailbox: 'INBOX',
    uid: 1,
    fromName: name,
    fromEmail: 'shop@example.org',
    subject: name,
    preview: name,
    receivedAt: _now,
    seen: false,
  );

  @override
  Future<List<VaultCard>> vaultCards({int? account}) async {
    final name = await _name(account);
    return [
      VaultCard(
        row: _row(account, name),
        kind: VaultKind.bill,
        key: name,
        title: name,
        merchant: name,
        amount: 999,
        currency: 'EUR',
        day: _now,
      ),
    ];
  }

  @override
  Future<List<AttachedFile>> attachedFiles({int? account}) async {
    final name = await _name(account);
    return [
      AttachedFile(
        _row(account, name),
        MailAttachment(
          part: 1,
          name: name,
          mime: 'application/zip',
          size: 2048,
        ),
      ),
    ];
  }

  @override
  Future<List<Newsletter>> newsletters(
    int offset,
    int limit, {
    int? account,
  }) async => [Newsletter(_row(account, await _name(account)), minutes: 3)];
}

typedef _Page = Widget Function(MailSource source, int? account);

void _none([Object? _, Object? _]) {}

final _pages = <String, (bool, _Page)>{
  'the Vault': (
    false,
    (s, a) => VaultBoard(
      source: s,
      account: a,
      now: () => _now,
      onOpen: _none,
      onToast: _none,
    ),
  ),
  'the Vault on the phone': (
    true,
    (s, a) => PhoneVault(
      source: s,
      account: a,
      now: () => _now,
      onBack: _none,
      onOpen: _none,
      onToast: _none,
      onCategory: _none,
    ),
  ),
  'a Vault page on the phone': (
    true,
    (s, a) => PhoneVaultPage(
      source: s,
      account: a,
      now: () => _now,
      category: VaultCategory.spending,
      onBack: _none,
      onOpen: _none,
      onToast: _none,
      onCategory: _none,
    ),
  ),
  'Attachments': (
    false,
    (s, a) => AttachmentBoard(
      source: s,
      account: a,
      now: () => _now,
      onOpen: _none,
      onToast: _none,
    ),
  ),
  'Attachments on the phone': (
    true,
    (s, a) => PhoneAttachments(
      source: s,
      account: a,
      now: () => _now,
      onBack: _none,
      onOpen: _none,
      onToast: _none,
    ),
  ),
  'Newsletters': (
    false,
    (s, a) =>
        NewsletterList(source: s, account: a, now: () => _now, onSelect: _none),
  ),
  'Newsletters on the phone': (
    true,
    (s, a) => PhoneNewsletters(
      source: s,
      account: a,
      now: () => _now,
      onBack: _none,
      onOpen: _none,
    ),
  ),
};

void main() {
  for (final MapEntry(key: what, value: (phone, page)) in _pages.entries) {
    group(what, () {
      Future<void> show(
        WidgetTester tester,
        MailSource source,
        int? account,
      ) async {
        tester.view.physicalSize = phone
            ? const Size(390, 844)
            : const Size(1440, 900);
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        await tester.pumpWidget(
          PiumaApp(home: (_, _) => Material(child: page(source, account))),
        );
        await tester.pumpAndSettle();
      }

      /// What is on screen is of these and nothing else.
      void sees(String? name) {
        expect(
          find.textContaining('Thing'),
          name == null ? findsNothing : findsWidgets,
        );
        for (final e in find.textContaining('Thing').evaluate()) {
          final widget = e.widget as Text;
          final text = widget.data ?? widget.textSpan!.toPlainText();
          expect(text, contains(name!));
        }
      }

      testWidgets('an answer about the account before is not shown', (
        tester,
      ) async {
        final source = _Gated();
        await show(tester, source, 1);
        await show(tester, source, 2);
        source.answer(2);
        await tester.pumpAndSettle();
        sees('Thing-2-v1');
        // The first account's comes last.
        source.answer(1);
        await tester.pumpAndSettle();
        sees('Thing-2-v1');

        // Nor kept as the second's: opened again, before anything is read.
        await tester.pumpWidget(const SizedBox());
        await show(tester, source, 2);
        sees('Thing-2-v1');
      });

      testWidgets('an answer to a page already closed is not kept', (
        tester,
      ) async {
        final source = _Gated();
        await show(tester, source, 1);
        await tester.pumpWidget(const SizedBox());
        source.version = 2;
        await show(tester, source, 1);
        source.answer(1, last: true);
        await tester.pumpAndSettle();
        sees('Thing-1-v2');
        // What the closed page asked for comes last.
        source.answer(1);
        await tester.pumpAndSettle();

        await tester.pumpWidget(const SizedBox());
        await show(tester, source, 1);
        sees('Thing-1-v2');
      });

      testWidgets('another account never shows the rows of the one before', (
        tester,
      ) async {
        final source = _Gated();
        await show(tester, source, 1);
        source.answer(1);
        await tester.pumpAndSettle();
        sees('Thing-1-v1');
        await show(tester, source, 2);
        sees(null);
        source.answer(2);
        await tester.pumpAndSettle();
        sees('Thing-2-v1');
        // Back to the first: what was read of it, at once.
        await show(tester, source, 1);
        sees('Thing-1-v1');
      });

      testWidgets('there and back, only the last question counts', (
        tester,
      ) async {
        final source = _Gated();
        await show(tester, source, 1);
        await show(tester, source, 2);
        source.version = 2;
        await show(tester, source, 1);
        expect(source.pending, 3);
        source.answer(1, last: true);
        source.answer(2);
        await tester.pumpAndSettle();
        sees('Thing-1-v2');
        source.answer(1);
        await tester.pumpAndSettle();
        sees('Thing-1-v2');
      });

      testWidgets('answers out of order leave the newest', (tester) async {
        final source = _Gated();
        await show(tester, source, 1);
        source.change();
        await tester.pump();
        source.answer(1, last: true);
        await tester.pumpAndSettle();
        sees('Thing-1-v2');
        source.answer(1);
        await tester.pumpAndSettle();
        sees('Thing-1-v2');
      });

      testWidgets('another source starts over and is followed', (tester) async {
        final (first, second) = (_Gated(), _Gated('B'));
        await show(tester, first, 1);
        await show(tester, second, 1);
        second.answer(1);
        first.answer(1);
        await tester.pumpAndSettle();
        sees('ThingB-1-v1');
        first.change();
        await tester.pump();
        expect(first.pending, 0);
        second.change();
        await tester.pump();
        second.answer(1);
        await tester.pumpAndSettle();
        sees('ThingB-1-v2');
      });
    });
  }
}
