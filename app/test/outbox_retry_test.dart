import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/mail/outbox_retry.dart';

const _minute = Duration(minutes: 1);

void main() {
  testWidgets('each pause is longer, up to the longest', (tester) async {
    var tries = 0;
    final retry = OutboxRetry(
      waiting: () async => true,
      send: () async => tries++,
    )..start();
    addTearDown(retry.dispose);
    var pause = 1;
    for (final next in [2, 4, 8, 10, 10]) {
      final before = tries;
      await tester.pump(_minute * pause - const Duration(seconds: 1));
      expect(tries, before, reason: 'before $pause minutes');
      await tester.pump(const Duration(seconds: 1));
      expect(tries, before + 1, reason: 'after $pause minutes');
      pause = next;
    }
    retry.dispose();
  });

  testWidgets('it stops once nothing waits, and starts over', (tester) async {
    var waits = false, asked = 0, tries = 0;
    final retry = OutboxRetry(
      waiting: () async {
        asked++;
        return waits;
      },
      send: () async => tries++,
    )..start();
    addTearDown(retry.dispose);
    await tester.pump(_minute);
    await tester.pump(_minute * 60);
    expect((asked, tries), (1, 0));
    waits = true;
    retry.start();
    await tester.pump(_minute);
    expect((asked, tries), (2, 1));
    retry.dispose();
  });

  testWidgets('one try at a time, however long it takes', (tester) async {
    var running = 0, most = 0, tries = 0;
    var hold = Completer<void>();
    final retry = OutboxRetry(
      waiting: () async => true,
      send: () async {
        tries++;
        running++;
        most = running > most ? running : most;
        await hold.future;
        running--;
      },
    )..start();
    addTearDown(retry.dispose);
    await tester.pump(_minute);
    // Something else is left waiting while it runs.
    retry.start();
    await tester.pump(_minute * 30);
    expect((tries, most), (1, 1));
    // The next comes after the first pause: there is something new.
    hold.complete();
    hold = Completer();
    await tester.pump();
    await tester.pump(_minute);
    expect((tries, most), (2, 1));
    hold.complete();
    await tester.pump();
    retry.dispose();
  });

  testWidgets('a try that fails is followed by the next', (tester) async {
    var asked = 0, tries = 0;
    final retry = OutboxRetry(
      waiting: () async {
        if (++asked == 1) throw StateError('the database is busy');
        return true;
      },
      send: () async {
        tries++;
        throw StateError('no keychain');
      },
    )..start();
    addTearDown(retry.dispose);
    await tester.pump(_minute);
    expect((asked, tries), (1, 0));
    await tester.pump(_minute * 2);
    expect((asked, tries), (2, 1));
    await tester.pump(_minute * 4);
    expect((asked, tries), (3, 2));
    retry.dispose();
  });

  testWidgets('more sends don’t put off a try already due', (tester) async {
    var tries = 0;
    final retry = OutboxRetry(
      waiting: () async => true,
      send: () async => tries++,
    )..start();
    addTearDown(retry.dispose);
    await tester.pump(const Duration(seconds: 40));
    retry.start();
    await tester.pump(const Duration(seconds: 20));
    expect(tries, 1);
    // In a longer pause, a new message starts them over.
    retry.start();
    await tester.pump(_minute);
    expect(tries, 2);
    retry.dispose();
  });

  testWidgets('nothing goes once disposed, even in a try', (tester) async {
    final answer = Completer<bool>();
    var asked = 0, sent = 0;
    final retry = OutboxRetry(
      waiting: () {
        asked++;
        return answer.future;
      },
      send: () async => sent++,
    )..start();
    await tester.pump(_minute);
    retry.dispose();
    answer.complete(true);
    await tester.pump(_minute * 60);
    retry.start();
    await tester.pump(_minute * 60);
    expect(asked, 1);
    expect(sent, 0);
  });
}
