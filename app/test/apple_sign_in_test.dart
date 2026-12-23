import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/mail/apple_sign_in.dart';
import 'package:piuma_mail/mail/mail_source.dart';

const _page =
    'https://login.example/authorize?client_id=x'
    '&redirect_uri=mail.piuma.app%3A%2F%2Foauth&state=s';

void main() {
  final binding = TestWidgetsFlutterBinding.ensureInitialized();
  final messenger = binding.defaultBinaryMessenger;
  late List<MethodCall> calls;
  late List<String> delivered;
  late int cancelled;
  late AppleSignIn signIn;

  void answer(Future<Object?> Function(MethodCall call) sheet) {
    messenger.setMockMethodCallHandler(AppleSignIn.channel, (call) async {
      calls.add(call);
      return call.method == 'authenticate' ? sheet(call) : null;
    });
  }

  Matcher fails(AddAccountError error) => throwsA(
    isA<AddAccountException>().having((e) => e.error, 'error', error),
  );

  setUp(() {
    calls = [];
    delivered = [];
    cancelled = 0;
    signIn = AppleSignIn(
      deliver: delivered.add,
      cancelEngine: () => cancelled++,
      limit: const Duration(milliseconds: 50),
    );
  });
  tearDown(() => messenger.setMockMethodCallHandler(AppleSignIn.channel, null));

  test('the callback scheme is the one the request comes back to', () {
    expect(AppleSignIn.callbackScheme(_page), 'mail.piuma.app');
    expect(
      AppleSignIn.callbackScheme(
        'https://accounts.google.com/o/oauth2/v2/auth?redirect_uri='
        'com.googleusercontent.apps.12-ab%3A%2Foauth2redirect',
      ),
      'com.googleusercontent.apps.12-ab',
    );
  });

  test('the callback address goes to the engine as it came', () async {
    answer((_) async => 'mail.piuma.app://oauth?code=c&state=s');
    await signIn.open(_page);
    expect(calls.single.arguments, {
      'url': _page,
      'callbackScheme': 'mail.piuma.app',
    });
    expect(delivered, ['mail.piuma.app://oauth?code=c&state=s']);
    expect(cancelled, 0);
  });

  test('closing the sheet cancels the sign-in', () async {
    answer((_) async => throw PlatformException(code: 'cancelled'));
    await expectLater(
      signIn.open(_page),
      fails(AddAccountError.signInCancelled),
    );
    expect(cancelled, 1);
    expect(delivered, isEmpty);
  });

  test('another failure, or no sheet at all, also ends the wait', () async {
    answer((_) async => throw PlatformException(code: 'failed', message: 'no'));
    await expectLater(signIn.open(_page), fails(AddAccountError.other));
    messenger.setMockMethodCallHandler(AppleSignIn.channel, null);
    await expectLater(
      signIn.open(_page),
      fails(AddAccountError.signInUnavailable),
    );
    expect(cancelled, 2);
  });

  test('a page left open runs out of time and is closed', () async {
    answer((_) => Completer<Object?>().future);
    await expectLater(
      signIn.open(_page),
      fails(AddAccountError.signInCancelled),
    );
    expect(cancelled, 1);
    expect(calls.map((c) => c.method), ['authenticate', 'cancel']);
  });

  test('cancelling in the app closes the sheet, once', () async {
    final sheet = Completer<Object?>();
    answer((_) => sheet.future);
    final open = expectLater(
      signIn.open(_page),
      fails(AddAccountError.signInCancelled),
    );
    signIn.cancel();
    sheet.completeError(PlatformException(code: 'cancelled'));
    await open;
    expect(calls.map((c) => c.method), ['authenticate', 'cancel']);
    expect(cancelled, 1);
  });

  test('a sheet replaced by a newer one does not end its sign-in', () async {
    final first = Completer<Object?>();
    final second = Completer<Object?>();
    final sheets = [first, second];
    answer((_) => sheets.removeAt(0).future);
    final old = expectLater(
      signIn.open(_page),
      fails(AddAccountError.signInCancelled),
    );
    final now = signIn.open(_page);
    first.completeError(PlatformException(code: 'cancelled'));
    await old;
    expect(cancelled, 0);
    second.complete('mail.piuma.app://oauth?code=2&state=s');
    await now;
    expect(delivered, ['mail.piuma.app://oauth?code=2&state=s']);
  });
}
