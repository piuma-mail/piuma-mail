import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/inbox/message_body.dart';
import 'package:piuma_mail/inbox/original_view.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:webview_flutter_android/webview_flutter_android.dart';
import 'package:webview_flutter_wkwebview/webview_flutter_wkwebview.dart';

class _Android extends Fake implements AndroidWebViewController {
  final set = <String, bool>{};

  @override
  Future<void> setUseWideViewPort(bool use) async => set['wide'] = use;

  @override
  Future<void> setAllowFileAccess(bool allow) async => set['files'] = allow;

  @override
  Future<void> setAllowContentAccess(bool enabled) async =>
      set['content'] = enabled;
}

class _WebKit extends Fake implements WebKitWebViewController {
  final set = <String, bool>{};

  @override
  Future<void> setAllowsLinkPreview(bool allow) async => set['preview'] = allow;
}

void main() {
  test('on Android an email reads no file and no app content', () {
    final platform = _Android();
    paperController(WebViewController.fromPlatform(platform));
    expect(platform.set, {'wide': true, 'files': false, 'content': false});
  });

  test('on an iPhone and a Mac a link held down loads no preview', () {
    final platform = _WebKit();
    paperController(WebViewController.fromPlatform(platform));
    expect(platform.set, {'preview': false});
  });

  test('the question names the address a text shows, not the sentence', () {
    String shown(String text) => shownAddress(text, 'https://www.evil.com/x');
    expect(shown(' www.bank.example '), 'www.bank.example');
    expect(
      shown('Hi. Visit https://bank.example/x today'),
      'https://bank.example/x',
    );
    expect(shown('v1.2 is on www.bank.example'), 'www.bank.example');
    expect(shown('bank.example \u2192'), 'bank.example');
    expect(shown('Sign in'), 'Sign in');
  });

  test('the question never names a number or where the link goes', () {
    String shown(String text) => shownAddress(text, 'https://www.evil.com/x');
    expect(shown('Price 9.99 paypal.com'), 'paypal.com');
    expect(shown('See evil.com and paypal.com'), 'paypal.com');
    expect(shown('https://evil.com or paypal.com'), 'paypal.com');
    expect(shown('Thanks.It is paypal.com'), 'paypal.com');
    // The one after the @ is where it goes, the one before it the lie.
    expect(
      shown('evil.com is www.paypal.com@evil.com'),
      'www.paypal.com@evil.com',
    );
    expect(shown('Visit paypal.com%40evil.com'), 'paypal.com%40evil.com');
    // An address in a query isn't where the first one goes.
    expect(shown('evil.com/?to=https://a.example paypal.com'), 'paypal.com');
    expect(
      shown('Visit https://paypal.com/?to=https://evil.com now'),
      'https://paypal.com/?to=https://evil.com',
    );
    // Nothing but the link's own site: the text as it is.
    expect(shown('See evil.com, 9.99'), 'See evil.com, 9.99');
    // A closing dot on the link's host makes it no other site.
    expect(
      shownAddress('See evil.com and paypal.com', 'https://evil.com./'),
      'paypal.com',
    );
  });

  test('the address is named without the punctuation around it', () {
    String shown(String text) => shownAddress(text, 'https://evil.com/');
    expect(shown('(paypal.com).'), 'paypal.com');
    expect(shown('Sign in (paypal.com).'), 'paypal.com');
    expect(
      shown('\u2192 \u00abhttps://paypal.com/in\u00bb'),
      'https://paypal.com/in',
    );
    expect(shown('Visit paypal\uFF0Ecom.'), 'paypal\uFF0Ecom');
  });
}
