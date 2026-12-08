import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/design/theme.dart';
import 'package:piuma_mail/design/tokens.g.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/settings/contacts_card.dart';
import 'package:piuma_mail/settings/settings_screen.dart';
import 'package:piuma_mail/widgets/switch.dart';

/// Sunday, December 6, 2026, 10:30: the day the boards were approved.
final _now = DateTime(2026, 12, 6, 10, 30);

const _personal = 1;
const _work = 2;

/// Settings › Accounts › [account], on the desktop or the phone.
Future<DemoMailSource> _account(
  WidgetTester tester, {
  String account = 'Work',
  bool phone = false,
  bool dark = false,
  DemoMailSource? demo,
}) async {
  tester.view.physicalSize = phone
      ? const Size(390, 844)
      : const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = demo ?? DemoMailSource(now: _now);
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) => SettingsScreen(
        source: source,
        onBack: () {},
        onAddAccount: () {},
        now: () => _now,
      ),
    ),
  );
  await tester.pumpAndSettle();
  await tester.tap(find.text(account));
  await tester.pumpAndSettle();
  final cap = find.text('CONTACTS');
  if (cap.evaluate().isNotEmpty) {
    await tester.ensureVisible(cap);
    await tester.pumpAndSettle();
  }
  return source;
}

/// Ends a test whose card still polls: the timers go with the card.
Future<void> _done(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump(const Duration(seconds: 1));
}

/// Lets the demo's answer (a few hundred milliseconds) come.
Future<void> _wait(WidgetTester tester) async {
  await tester.pump(const Duration(seconds: 1));
  await tester.pumpAndSettle();
}

Finder get _card => find.byType(ContactsCard);

Finder _inCard(String text) =>
    find.descendant(of: _card, matching: find.text(text));

void main() {
  for (final phone in [false, true]) {
    final where = phone ? 'phone' : 'desktop';

    testWidgets('$where: an address book found with the account is on', (
      tester,
    ) async {
      await _account(tester, phone: phone);
      expect(_inCard('412 contacts · synced 4 min ago'), findsOneWidget);
      expect(
        _inCard('CardDAV dav.studio.it · found with the account'),
        findsOneWidget,
      );
      expect(_inCard('Sync now'), findsOneWidget);
      expect(_inCard('Change address'), findsOneWidget);
      final toggle = tester.widget<PiumaSwitch>(
        find.descendant(of: _card, matching: find.byType(PiumaSwitch)),
      );
      expect(toggle.value, isTrue);
    });

    testWidgets('$where: turned off, the contacts go from this device', (
      tester,
    ) async {
      final source = await _account(tester, phone: phone);
      await tester.tap(
        find.descendant(of: _card, matching: find.byType(PiumaSwitch)),
      );
      await tester.pumpAndSettle();
      expect(source.contacts[_work]!.state, ContactsState.off);
      expect(_inCard('412 contacts · synced 4 min ago'), findsNothing);
      expect(
        tester
            .widget<PiumaSwitch>(
              find.descendant(of: _card, matching: find.byType(PiumaSwitch)),
            )
            .value,
        isFalse,
      );
      // Back on: it looks again, and finds it.
      await tester.tap(
        find.descendant(of: _card, matching: find.byType(PiumaSwitch)),
      );
      await tester.pump();
      expect(
        _inCard('Looking for an address book on studio.it…'),
        findsOneWidget,
      );
      await tester.pump(const Duration(seconds: 1));
      expect(_inCard('128 contacts · synced just now'), findsOneWidget);
      await _done(tester);
    });

    testWidgets('$where: Sync now reads the address book again', (
      tester,
    ) async {
      final source = await _account(tester, phone: phone);
      await tester.tap(_inCard('Sync now'));
      await tester.pump();
      expect(_inCard('Syncing…'), findsOneWidget);
      await tester.pump(const Duration(seconds: 1));
      expect(source.contacts[_work]!.syncedAt, _now);
      expect(_inCard('412 contacts · synced just now'), findsOneWidget);
      await _done(tester);
    });

    testWidgets('$where: a failed sync keeps the contacts here', (
      tester,
    ) async {
      final demo = DemoMailSource(now: _now);
      demo.contacts[_work] = ContactsStatus(
        state: ContactsState.failed,
        count: 412,
        syncedAt: _now.subtract(const Duration(days: 1)),
        server: 'dav.studio.it',
        domain: 'studio.it',
        problem: ContactsProblem.signIn,
      );
      await _account(tester, phone: phone, demo: demo);
      expect(
        _inCard("Can’t sign in to dav.studio.it · last synced yesterday"),
        findsOneWidget,
      );
      expect(
        _inCard('The 412 contacts already here are still suggested.'),
        findsOneWidget,
      );
      expect(_inCard('Try again'), findsOneWidget);
    });

    testWidgets('$where: Google asks for its OK once, in the browser', (
      tester,
    ) async {
      final demo = DemoMailSource(now: _now)
        ..contacts[_work] = const ContactsStatus(
          state: ContactsState.needsConsent,
          domain: 'gmail.com',
          via: ContactsVia.provider,
          provider: 'Google',
        );
      await _account(tester, phone: phone, demo: demo);
      expect(
        _inCard('Google needs your OK before Piuma can read your contacts.'),
        findsOneWidget,
      );
      expect(
        _inCard(
          'Opens Google’s page once. They come to this device only; '
          'Piuma never changes them.',
        ),
        findsOneWidget,
      );
      // No address to type, and no switch before the OK.
      expect(
        find.descendant(of: _card, matching: find.byType(TextField)),
        findsNothing,
      );
      expect(
        find.descendant(of: _card, matching: find.byType(PiumaSwitch)),
        findsNothing,
      );
      await tester.tap(_inCard('Allow in the browser'));
      await _wait(tester);
      expect(_inCard('286 contacts · synced just now'), findsOneWidget);
      expect(_inCard('CardDAV · Google'), findsOneWidget);
      expect(_inCard('Sync now'), findsOneWidget);
      // Google's own server: no address to change.
      expect(_inCard('Change address'), findsNothing);
      await _done(tester);
    });

    testWidgets('$where: contacts left unticked on Google’s page are said', (
      tester,
    ) async {
      final demo = DemoMailSource(now: _now)
        ..contactsGranted = false
        ..contacts[_work] = const ContactsStatus(
          state: ContactsState.needsConsent,
          domain: 'gmail.com',
          via: ContactsVia.provider,
          provider: 'Google',
        );
      await _account(tester, phone: phone, demo: demo);
      await tester.tap(_inCard('Allow in the browser'));
      await _wait(tester);
      expect(
        _inCard(
          'Google didn’t share your contacts. On Google’s page, tick the '
          'box for contacts.',
        ),
        findsOneWidget,
      );
      expect(_inCard('Your mail keeps working either way.'), findsOneWidget);
      demo.contactsGranted = true;
      await tester.tap(_inCard('Try again'));
      await _wait(tester);
      expect(_inCard('CardDAV · Google'), findsOneWidget);
      await _done(tester);
    });

    testWidgets('$where: Microsoft asks for its OK once and reads Graph', (
      tester,
    ) async {
      // Where every Microsoft account starts: its sign-in asks for mail
      // alone, contacts only from this card.
      final demo = DemoMailSource(now: _now)
        ..contacts[_work] = const ContactsStatus(
          state: ContactsState.needsConsent,
          domain: 'outlook.com',
          via: ContactsVia.provider,
          provider: 'Microsoft',
          graph: true,
        );
      await _account(tester, phone: phone, demo: demo);
      expect(
        _inCard('Microsoft needs your OK before Piuma can read your contacts.'),
        findsOneWidget,
      );
      await tester.tap(_inCard('Allow in the browser'));
      await _wait(tester);
      expect(_inCard('286 contacts · synced just now'), findsOneWidget);
      expect(_inCard('Graph · Microsoft'), findsOneWidget);
      expect(_inCard('CardDAV · Microsoft'), findsNothing);
      expect(_inCard('Change address'), findsNothing);
      // Synced again, and turned off: still Graph's.
      await tester.tap(_inCard('Sync now'));
      await _wait(tester);
      expect(_inCard('Graph · Microsoft'), findsOneWidget);
      await _done(tester);
    });

    testWidgets('$where: contacts Microsoft didn’t share are said', (
      tester,
    ) async {
      final demo = DemoMailSource(now: _now)
        ..contactsGranted = false
        ..contacts[_work] = const ContactsStatus(
          state: ContactsState.needsConsent,
          domain: 'contoso.example',
          via: ContactsVia.provider,
          provider: 'Microsoft',
          graph: true,
        );
      await _account(tester, phone: phone, demo: demo);
      await tester.tap(_inCard('Allow in the browser'));
      await _wait(tester);
      expect(
        _inCard(
          'Microsoft didn’t share your contacts. Allow it on Microsoft’s '
          'page; for a work account, your admin may need to allow it.',
        ),
        findsOneWidget,
      );
      // No box to tick on Microsoft's page.
      expect(find.textContaining('tick the box'), findsNothing);
      expect(_inCard('Your mail keeps working either way.'), findsOneWidget);
      demo.contactsGranted = true;
      await tester.tap(_inCard('Try again'));
      await _wait(tester);
      expect(_inCard('Graph · Microsoft'), findsOneWidget);
      await _done(tester);
    });

    testWidgets('$where: Google out of reach offers to try again, not an '
        'address', (tester) async {
      final demo = DemoMailSource(now: _now)
        ..contacts[_work] = const ContactsStatus(
          state: ContactsState.notFound,
          domain: 'gmail.com',
          via: ContactsVia.provider,
          provider: 'Google',
        );
      await _account(tester, phone: phone, demo: demo);
      expect(
        _inCard('Can’t read your contacts from Google right now.'),
        findsOneWidget,
      );
      expect(_inCard('Try again'), findsOneWidget);
      expect(
        find.descendant(of: _card, matching: find.byType(TextField)),
        findsNothing,
      );
      expect(_inCard('Enter its address'), findsNothing);
    });

    testWidgets('$where: leaving while Google’s page waits cancels it', (
      tester,
    ) async {
      final demo = _AllowWaits(now: _now)
        ..contacts[_work] = const ContactsStatus(
          state: ContactsState.needsConsent,
          domain: 'gmail.com',
          via: ContactsVia.provider,
          provider: 'Google',
        );
      await _account(tester, phone: phone, demo: demo);
      await tester.tap(_inCard('Allow in the browser'));
      await tester.pump();
      expect(demo.cancelled, 0);
      await _done(tester);
      expect(demo.cancelled, 1);
    });

    testWidgets('$where: an address typed on a Google account can change, '
        'and Google is looked for on its own server', (tester) async {
      final demo = DemoMailSource(now: _now)
        ..contacts[_work] = ContactsStatus(
          state: ContactsState.on,
          count: 12,
          syncedAt: _now,
          server: 'dav.example.com',
          domain: 'example.com',
          via: ContactsVia.address,
          provider: 'Google',
        );
      await _account(tester, phone: phone, demo: demo);
      expect(_inCard('Change address'), findsOneWidget);
      await _done(tester);
      await _board(
        tester,
        phone: phone,
        dark: false,
        states: const [
          ContactsStatus(
            state: ContactsState.looking,
            server: 'www.googleapis.com',
            domain: 'example.com',
            via: ContactsVia.provider,
            provider: 'Google',
          ),
        ],
      );
      expect(
        _inCard('Looking for an address book on www.googleapis.com…'),
        findsOneWidget,
      );
      await _done(tester);
    });

    testWidgets('$where: turned off and on again before the engine answers, '
        'Google is still looked for on its own server', (tester) async {
      final demo = _TurnWaits(now: _now)
        ..contacts[_work] = ContactsStatus(
          state: ContactsState.on,
          count: 12,
          syncedAt: _now,
          server: 'www.googleapis.com',
          domain: 'example.com',
          via: ContactsVia.provider,
          provider: 'Google',
        );
      await _account(tester, phone: phone, demo: demo);
      final toggle = find.descendant(
        of: _card,
        matching: find.byType(PiumaSwitch),
      );
      await tester.tap(toggle);
      await tester.pump();
      await tester.tap(toggle);
      await tester.pump();
      expect(
        _inCard('Looking for an address book on www.googleapis.com…'),
        findsOneWidget,
      );
      await _done(tester);
    });

    testWidgets('$where: Microsoft accounts show no card yet', (tester) async {
      final demo = DemoMailSource(now: _now);
      demo.contacts.remove(_work);
      tester.view.physicalSize = phone
          ? const Size(390, 844)
          : const Size(1440, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => SettingsScreen(
            source: demo,
            onBack: () {},
            onAddAccount: () {},
            now: () => _now,
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Work'));
      await tester.pumpAndSettle();
      expect(find.text('CONTACTS'), findsNothing);
    });
  }

  testWidgets('desktop: no address book found, the address is typed', (
    tester,
  ) async {
    final source = await _account(tester, account: 'Personal');
    expect(
      _inCard(
        'No address book found for posta.it. If your provider has one, '
        'paste its address.',
      ),
      findsOneWidget,
    );
    expect(
      _inCard('Uses this account’s user name and password.'),
      findsOneWidget,
    );
    await tester.enterText(
      find.descendant(of: _card, matching: find.byType(TextField)),
      'nothing',
    );
    await tester.tap(_inCard('Connect'));
    await _wait(tester);
    expect(
      _inCard('No address book found there. Check the address.'),
      findsOneWidget,
    );
    await tester.enterText(
      find.descendant(of: _card, matching: find.byType(TextField)),
      'https://dav.example.com/',
    );
    await tester.tap(_inCard('Connect'));
    await _wait(tester);
    expect(source.contactsConnected.last, ('https://dav.example.com/', '', ''));
    expect(
      _inCard('CardDAV dav.example.com · the address you entered'),
      findsOneWidget,
    );
    expect(source.contacts[_personal]!.state, ContactsState.on);
  });

  testWidgets('desktop: Use another sign-in asks for a user name', (
    tester,
  ) async {
    final source = await _account(tester, account: 'Personal');
    await tester.tap(_inCard('Use another sign-in'));
    await tester.pumpAndSettle();
    final fields = find.descendant(of: _card, matching: find.byType(TextField));
    expect(fields, findsNWidgets(3));
    await tester.enterText(fields.at(0), 'https://dav.example.com/');
    await tester.enterText(fields.at(1), 'alex');
    await tester.enterText(fields.at(2), 'wrong');
    await tester.tap(_inCard('Connect'));
    await _wait(tester);
    expect(_inCard('Wrong user name or password.'), findsOneWidget);
    await tester.enterText(fields.at(2), 'secret');
    await tester.tap(_inCard('Connect'));
    await _wait(tester);
    expect(source.contactsConnected.last, (
      'https://dav.example.com/',
      'alex',
      'secret',
    ));
    expect(
      _inCard('CardDAV dav.example.com · signed in as alex'),
      findsOneWidget,
    );
  });

  testWidgets('desktop: another sign-in without a user name is never sent', (
    tester,
  ) async {
    final source = await _account(tester, account: 'Personal');
    await tester.tap(_inCard('Use another sign-in'));
    await tester.pumpAndSettle();
    final fields = find.descendant(of: _card, matching: find.byType(TextField));
    await tester.enterText(fields.at(0), 'https://dav.example.com/');
    await tester.enterText(fields.at(2), 'secret');
    await tester.tap(_inCard('Connect'));
    await _wait(tester);
    const needed = 'The address book’s own sign-in needs a user name.';
    expect(_inCard(needed), findsOneWidget);
    // Nor with Enter in the address field.
    await tester.showKeyboard(fields.at(0));
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await _wait(tester);
    expect(_inCard(needed), findsOneWidget);
    expect(source.contactsConnected, isEmpty);
    expect(source.contacts[_personal]!.state, ContactsState.notFound);
  });

  testWidgets('desktop: a user name inside the address is refused', (
    tester,
  ) async {
    final source = await _account(tester, account: 'Personal');
    await tester.enterText(
      find.descendant(of: _card, matching: find.byType(TextField)),
      'https://alex:secret@dav.example.com/',
    );
    await tester.tap(_inCard('Connect'));
    await _wait(tester);
    expect(
      _inCard(
        'Leave the user name and password out of the address: enter them '
        'below.',
      ),
      findsOneWidget,
    );
    expect(source.contactsConnected, isEmpty);
  });

  testWidgets('desktop: Enter in the password field connects', (tester) async {
    final source = await _account(tester, account: 'Personal');
    await tester.tap(_inCard('Use another sign-in'));
    await tester.pumpAndSettle();
    final fields = find.descendant(of: _card, matching: find.byType(TextField));
    await tester.enterText(fields.at(0), 'https://dav.example.com/');
    await tester.enterText(fields.at(1), 'alex');
    await tester.enterText(fields.at(2), 'secret');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await _wait(tester);
    expect(source.contactsConnected.last, (
      'https://dav.example.com/',
      'alex',
      'secret',
    ));
    expect(
      _inCard('CardDAV dav.example.com · signed in as alex'),
      findsOneWidget,
    );
  });

  testWidgets('phone: Enter in the password field connects and closes', (
    tester,
  ) async {
    final source = await _account(tester, account: 'Personal', phone: true);
    await tester.tap(_inCard('Enter its address'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Use another sign-in'));
    await tester.pumpAndSettle();
    final fields = find.byType(TextField);
    await tester.enterText(
      fields.at(fields.evaluate().length - 3),
      'dav.example.org',
    );
    await tester.enterText(fields.at(fields.evaluate().length - 2), 'alex');
    await tester.enterText(fields.last, 'secret');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await _wait(tester);
    expect(find.text('Address book'), findsNothing);
    expect(source.contactsConnected.last, (
      'dav.example.org',
      'alex',
      'secret',
    ));
    expect(
      _inCard('CardDAV dav.example.org · signed in as alex'),
      findsOneWidget,
    );
  });

  testWidgets('a look that fails at once leaves the address to type', (
    tester,
  ) async {
    final demo = _LookFails(now: _now);
    demo.contacts[_work] = const ContactsStatus(domain: 'studio.it');
    await _account(tester, demo: demo);
    expect(_inCard('Looking for an address book on studio.it…'), findsNothing);
    expect(
      _inCard(
        'No address book found for studio.it. If your provider has one, '
        'paste its address.',
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(of: _card, matching: find.byType(TextField)),
      findsOneWidget,
    );
  });

  testWidgets('turned back on, a look that fails leaves the address to type', (
    tester,
  ) async {
    final demo = _TurnOnFails(now: _now);
    demo.contacts[_work] = const ContactsStatus(
      state: ContactsState.off,
      domain: 'studio.it',
    );
    await _account(tester, demo: demo);
    await tester.tap(
      find.descendant(of: _card, matching: find.byType(PiumaSwitch)),
    );
    await _wait(tester);
    // Not a spinner for ever: the address can be typed instead.
    expect(_inCard('Looking for an address book on studio.it…'), findsNothing);
    expect(
      _inCard(
        'No address book found for studio.it. If your provider has one, '
        'paste its address.',
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(of: _card, matching: find.byType(TextField)),
      findsOneWidget,
    );
  });

  testWidgets('desktop: Change address opens the field in the card', (
    tester,
  ) async {
    await _account(tester);
    await tester.tap(_inCard('Change address'));
    await tester.pumpAndSettle();
    expect(
      find.descendant(of: _card, matching: find.byType(TextField)),
      findsOneWidget,
    );
    await tester.tap(_inCard('Cancel'));
    await tester.pumpAndSettle();
    expect(
      find.descendant(of: _card, matching: find.byType(TextField)),
      findsNothing,
    );
  });

  testWidgets('phone: the address is typed in a sheet', (tester) async {
    final source = await _account(tester, account: 'Personal', phone: true);
    expect(_inCard('No address book found for posta.it.'), findsOneWidget);
    await tester.tap(_inCard('Enter its address'));
    await tester.pumpAndSettle();
    expect(find.text('Address book'), findsOneWidget);
    expect(
      find.text('Signs in as matteo@posta.it with this account’s password.'),
      findsOneWidget,
    );
    await tester.enterText(
      find.byType(TextField).last,
      'dav.example.org/addressbooks/alex/',
    );
    await tester.tap(find.text('Connect'));
    await _wait(tester);
    expect(find.text('Address book'), findsNothing);
    expect(
      source.contactsConnected.last.$1,
      'dav.example.org/addressbooks/alex/',
    );
    expect(
      _inCard('CardDAV dav.example.org · the address you entered'),
      findsOneWidget,
    );
  });

  testWidgets('a book left out as not trusted is said', (tester) async {
    final demo = DemoMailSource(now: _now);
    demo.contacts[_work] = ContactsStatus(
      state: ContactsState.failed,
      count: 412,
      syncedAt: _now.subtract(const Duration(minutes: 4)),
      server: 'dav.example.com',
      domain: 'example.com',
      problem: ContactsProblem.untrusted,
    );
    await _account(tester, demo: demo);
    expect(
      _inCard(
        'An address book on another server wasn’t read, to keep your '
        'password safe · last synced 4 min ago',
      ),
      findsOneWidget,
    );
    expect(
      _inCard('The 412 contacts already here are still suggested.'),
      findsOneWidget,
    );
  });

  testWidgets('the first time it is shown, the card looks', (tester) async {
    final demo = DemoMailSource(now: _now);
    demo.contacts[_work] = const ContactsStatus(domain: 'studio.it');
    await _account(tester, demo: demo);
    expect(demo.contacts[_work]!.state, ContactsState.notFound);
    expect(
      _inCard(
        'No address book found for studio.it. If your provider has one, '
        'paste its address.',
      ),
      findsOneWidget,
    );
  });

  // The card in every state (`ContactsStatesToApprove`, 1 to 4, plus
  // on and off), in light and dark, on the desktop and the phone.
  for (final phone in [false, true]) {
    for (final dark in [false, true]) {
      final name = '${phone ? 'phone' : 'desktop'}_${dark ? 'dark' : 'light'}';
      testWidgets('contacts_card_states_$name golden', (tester) async {
        await _board(tester, phone: phone, dark: dark);
        await expectLater(
          find.byKey(const ValueKey('board')),
          matchesGoldenFile('goldens/contacts_card_states_$name.png'),
        );
        await _done(tester);
      }, tags: ['golden']);
    }
  }

  // Google's states (`ContactsStatesToApprove`, 5, 6 and 9, with a failed
  // sync and Google out of reach), in light and dark, desktop and phone.
  for (final phone in [false, true]) {
    for (final dark in [false, true]) {
      final name = '${phone ? 'phone' : 'desktop'}_${dark ? 'dark' : 'light'}';
      testWidgets('contacts_card_google_$name golden', (tester) async {
        await _board(tester, phone: phone, dark: dark, states: _google);
        await expectLater(
          find.byKey(const ValueKey('board')),
          matchesGoldenFile('goldens/contacts_card_google_$name.png'),
        );
        await _done(tester);
      }, tags: ['golden']);
    }
  }

  // Microsoft's states: Google's layouts with Microsoft's words.
  for (final phone in [false, true]) {
    for (final dark in [false, true]) {
      final name = '${phone ? 'phone' : 'desktop'}_${dark ? 'dark' : 'light'}';
      testWidgets('contacts_card_microsoft_$name golden', (tester) async {
        await _board(tester, phone: phone, dark: dark, states: _microsoft);
        await expectLater(
          find.byKey(const ValueKey('board')),
          matchesGoldenFile('goldens/contacts_card_microsoft_$name.png'),
        );
        await _done(tester);
      }, tags: ['golden']);
    }
  }

  testWidgets('phone contacts sheet golden', (tester) async {
    await _account(tester, account: 'Personal', phone: true);
    await tester.tap(_inCard('Enter its address'));
    await tester.pumpAndSettle();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_contacts_sheet_light.png'),
    );
  }, tags: ['golden']);
}

/// A Google account's card in each of its states.
final _google = <ContactsStatus>[
  const ContactsStatus(
    state: ContactsState.needsConsent,
    domain: 'gmail.com',
    via: ContactsVia.provider,
    provider: 'Google',
  ),
  const ContactsStatus(
    state: ContactsState.consentDeclined,
    domain: 'gmail.com',
    via: ContactsVia.provider,
    provider: 'Google',
  ),
  ContactsStatus(
    state: ContactsState.on,
    count: 286,
    syncedAt: _now.subtract(const Duration(minutes: 2)),
    server: 'www.googleapis.com',
    domain: 'gmail.com',
    via: ContactsVia.provider,
    provider: 'Google',
  ),
  ContactsStatus(
    state: ContactsState.failed,
    count: 286,
    syncedAt: _now.subtract(const Duration(days: 1)),
    server: 'www.googleapis.com',
    domain: 'gmail.com',
    via: ContactsVia.provider,
    provider: 'Google',
    problem: ContactsProblem.unreachable,
  ),
  const ContactsStatus(
    state: ContactsState.notFound,
    domain: 'gmail.com',
    via: ContactsVia.provider,
    provider: 'Google',
  ),
];

/// A Microsoft account's card in each of its states.
final _microsoft = <ContactsStatus>[
  for (final s in _google)
    ContactsStatus(
      state: s.state,
      count: s.count,
      syncedAt: s.syncedAt,
      server: s.server.isEmpty ? '' : 'graph.microsoft.com',
      domain: 'outlook.com',
      via: s.via,
      provider: 'Microsoft',
      problem: s.problem,
      graph: true,
    ),
];

/// Every state of the card, one above the other: those of an account
/// signed in with a password, or `states`.
Future<void> _board(
  WidgetTester tester, {
  required bool phone,
  required bool dark,
  List<ContactsStatus>? states,
}) async {
  tester.view.physicalSize = Size(phone ? 390 : 560, 1400);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final demo = DemoMailSource(now: _now);
  final cards =
      states ??
      <ContactsStatus>[
        const ContactsStatus(
          state: ContactsState.looking,
          domain: 'example.com',
        ),
        const ContactsStatus(
          state: ContactsState.syncing,
          count: 1200,
          done: 1200,
          total: 3480,
          server: 'dav.example.com',
          domain: 'example.com',
        ),
        const ContactsStatus(
          state: ContactsState.notFound,
          domain: 'example.org',
        ),
        ContactsStatus(
          state: ContactsState.failed,
          count: 412,
          syncedAt: _now.subtract(const Duration(days: 1)),
          server: 'dav.example.com',
          domain: 'example.com',
          problem: ContactsProblem.signIn,
        ),
        ContactsStatus(
          state: ContactsState.on,
          count: 412,
          syncedAt: _now.subtract(const Duration(minutes: 4)),
          server: 'dav.example.com',
          domain: 'example.com',
        ),
        const ContactsStatus(state: ContactsState.off, domain: 'example.com'),
      ];
  for (final (i, s) in cards.indexed) {
    demo.contacts[100 + i] = s;
  }
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) => Builder(
        builder: (context) => Container(
          key: const ValueKey('board'),
          color: PiumaTheme.of(context).bg,
          padding: const EdgeInsets.all(PiumaSpace.s16),
          child: Material(
            type: MaterialType.transparency,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                for (final (i, _) in cards.indexed)
                  ContactsCard(
                    source: demo,
                    phone: phone,
                    now: () => _now,
                    account: MailAccount(
                      id: 100 + i,
                      name: 'Work',
                      email: 'alex@example.com',
                      color: PiumaAccountColors.lavoro,
                    ),
                  ),
              ],
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// A demo whose look for an address book fails before it begins (the
/// account's password unreadable).
class _LookFails extends DemoMailSource {
  _LookFails({super.now});

  @override
  Future<ContactsStatus> lookForContacts(int accountId) async =>
      throw const AddAccountException(AddAccountError.keychain);
}

/// A demo where turning contacts back on clears "off", then can't look
/// (the account's password unreadable).
class _TurnOnFails extends DemoMailSource {
  _TurnOnFails({super.now});

  @override
  Future<ContactsStatus> setContactsOn(int accountId, bool on) async {
    if (!on) return super.setContactsOn(accountId, on);
    contacts[accountId] = ContactsStatus(domain: contacts[accountId]!.domain);
    throw const AddAccountException(AddAccountError.keychain);
  }
}

/// A demo where turning contacts off or on never gets an answer.
class _TurnWaits extends DemoMailSource {
  _TurnWaits({super.now});

  @override
  Future<ContactsStatus> setContactsOn(int accountId, bool on) =>
      Completer<ContactsStatus>().future;
}

/// A demo whose Google page never answers, counting the sign-ins
/// cancelled.
class _AllowWaits extends DemoMailSource {
  _AllowWaits({super.now});

  int cancelled = 0;

  @override
  Future<ContactsStatus> allowContacts(int accountId) =>
      Completer<ContactsStatus>().future;

  @override
  void cancelOAuth() => cancelled++;
}
