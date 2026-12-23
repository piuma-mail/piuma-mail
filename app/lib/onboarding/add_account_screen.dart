import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:intl/intl.dart';

import '../feedback/report_context.dart';
import '../design/icons.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../feedback/report_sheet.dart';
import '../inbox/inbox_screen.dart' show phoneWidth;
import '../l10n/app_localizations.dart';
import '../mail/account_colors.dart';
import '../mail/mail_source.dart';
import '../widgets/brand.dart';
import '../widgets/button.dart';
import '../widgets/progress.dart';
import '../widgets/text_field.dart';
import 'account_errors.dart';
import 'pair_screen.dart';
import 'providers.dart';
import 'scan_pair.dart';
import '../widgets/bidi.dart';

/// The address; the settings found, or typed in; or, from "Or start
/// from", a provider's app password; or a provider's own sign-in page
/// (Microsoft, Google).
enum _Step { email, found, manual, provider, oauth }

/// Adding an IMAP account, laid out like the desktop `OnboardingDesktop`
/// mockup and following the steps of the phone `Onboarding` flow: the
/// address first, then the settings the engine found (or a manual form).
/// Below [phoneWidth] it takes the phone `Onboarding` pages, starting with
/// the welcome page on first run.
class AddAccountScreen extends StatefulWidget {
  const AddAccountScreen({
    super.key,
    required this.source,
    required this.onDone,
    this.onCancel,
    this.now = DateTime.now,
    this.scanner,
    this.preset,
  });

  final MailSource source;
  final ValueChanged<MailAccount> onDone;

  /// An account from a settings file: the form opens filled in with it,
  /// and only the password is left to type.
  final AccountPreset? preset;
  final VoidCallback? onCancel;
  final DateTime Function() now;

  /// Reads QR codes when linking with one; left out, the camera.
  final PairScanner? scanner;

  @override
  State<AddAccountScreen> createState() => _AddAccountScreenState();
}

class _AddAccountScreenState extends State<AddAccountScreen> {
  _Step _step = _Step.email;

  /// First run: nothing to go back to, so the phone starts with a welcome.
  bool get _firstRun => widget.onCancel == null;
  late bool _welcome = _firstRun;
  final _email = TextEditingController();
  final _password = TextEditingController();
  final _username = TextEditingController();
  final _imapHost = TextEditingController();
  final _imapPort = TextEditingController(text: '993');
  final _smtpHost = TextEditingController();
  final _smtpPort = TextEditingController(text: '465');
  final _name = TextEditingController();
  final _sender = TextEditingController();
  ServerSecurity _imapSecurity = ServerSecurity.tls;
  ServerSecurity _smtpSecurity = ServerSecurity.tls;

  /// The manual form sets up one JMAP server instead of IMAP and SMTP.
  bool _jmap = false;
  final _jmapServer = TextEditingController();
  FoundSettings? _found;

  /// The address [_found] was looked up for, and the one the servers in
  /// the manual form were filled for: another address fills them again.
  String? _foundFor;
  String? _filledFor;

  /// The address the password was typed for: another address (back, a new
  /// one) starts without it, so it is never sent to that one's servers.
  String? _passwordFor;
  MailProvider? _provider;
  bool _notFound = false;
  bool _showPassword = false;
  bool _busy = false;
  AddAccountError? _error;

  /// With [AddAccountError.certificate]: the certificate refused.
  CertificateProblem? _certificate;

  /// The error and its report link, scrolled into view when they appear.
  final _errorKey = GlobalKey();

  /// Certificates the person chose to trust for this account.
  final _trusted = <TrustedCertificate>[];

  /// The provider of [_Step.oauth]: `microsoft`, `google`.
  String? _oauth;

  /// "Advanced: your own client ID" is open.
  bool _advanced = false;
  final _clientId = TextEditingController();
  final _tenant = TextEditingController();
  final _clientSecret = TextEditingController();

  /// The account just connected: "Account connected" shows it until Go to
  /// inbox or Add another account.
  MailAccount? _added;

  /// First run: "I already use Piuma on another device" was tapped, so a
  /// space in the mailbox signed in to leads to pairing.
  bool _joining = false;

  /// The space found in [_added]'s mailbox: `PairPhone` takes over.
  SpaceFound? _space;

  /// "I already use Piuma" on a phone with a camera: `QrPairToApprove`'s
  /// "Link this phone" shows, to scan a linked device's code.
  bool _scanning = false;

  /// Linked with a scanned code: "Phone paired" shows for [_added].
  bool _pairedByCode = false;

  /// Checking the newly connected account for an existing sync space failed
  /// (offline / server error): visibly reported so it is never silently ignored.
  bool _spaceLookupFailed = false;
  bool _retryingSpace = false;

  /// After signing in on a device not syncing yet: check every newly added
  /// account for an existing sync space, and visibly report lookup errors.
  Future<SpaceFound?> _lookForSpace(MailAccount account) async {
    _spaceLookupFailed = false;
    if (widget.source.syncState().on) return null;
    try {
      return await widget.source.findSpace(account.id);
    } catch (_) {
      _spaceLookupFailed = true;
      return null;
    }
  }

  Future<void> _retrySpaceLookup() async {
    final account = _added;
    if (account == null || _retryingSpace) return;
    setState(() => _retryingSpace = true);
    final found = await _lookForSpace(account);
    if (!mounted) return;
    setState(() {
      _retryingSpace = false;
      _space = found;
    });
  }

  late Color _color = _freeColor();

  @override
  void initState() {
    super.initState();
    if (widget.preset case final p?) _fillFrom(p);
  }

  /// The manual form filled in from a settings file; the password stays
  /// empty, for the person to type.
  void _fillFrom(AccountPreset p) {
    _welcome = false;
    _email.text = p.email;
    _passwordFor = p.email;
    _filledFor = p.email;
    _username.text = p.username.isEmpty ? p.email : p.username;
    _name.text = p.name;
    _sender.text = p.senderName;
    _jmap = p.jmap;
    _jmapServer.text = p.jmapUrl;
    if (p.imapHost.isNotEmpty) {
      _imapHost.text = p.imapHost;
      _imapPort.text = '${p.imapPort}';
      _imapSecurity = p.imapStartTls
          ? ServerSecurity.startTls
          : ServerSecurity.tls;
    }
    if (p.smtpHost.isNotEmpty) {
      _smtpHost.text = p.smtpHost;
      _smtpPort.text = '${p.smtpPort}';
      _smtpSecurity = p.smtpStartTls
          ? ServerSecurity.startTls
          : ServerSecurity.tls;
    }
    final hex = int.tryParse(p.color.replaceFirst('#', ''), radix: 16);
    if (p.color.length == 7 && hex != null) {
      final color = Color(0xFF000000 | hex);
      if (PiumaAccountColors.all.contains(color)) _color = color;
    }
    _step = _Step.manual;
  }

  /// The first color no account has yet, else round again.
  Color _freeColor() => freeAccountColor(widget.source.accounts);

  List<TextEditingController> get _controllers => [
    _email,
    _password,
    _username,
    _imapHost,
    _imapPort,
    _smtpHost,
    _smtpPort,
    _name,
    _sender,
    _jmapServer,
    _clientId,
    _tenant,
    _clientSecret,
  ];

  @override
  void dispose() {
    if (_busy && _step == _Step.oauth) widget.source.cancelOAuth();
    for (final c in _controllers) {
      c.dispose();
    }
    super.dispose();
  }

  String get _domain {
    final at = _email.text.lastIndexOf('@');
    return at < 0 ? '' : _email.text.substring(at + 1).trim().toLowerCase();
  }

  bool get _emailReady {
    final e = _email.text.trim();
    final at = e.lastIndexOf('@');
    return at > 0 && e.substring(at + 1).contains('.');
  }

  bool get _ready => switch (_step) {
    _Step.email => _emailReady,
    _Step.found => _password.text.isNotEmpty,
    _Step.provider => _emailReady && _password.text.trim().isNotEmpty,
    _Step.oauth => _emailReady && _oauthAvailable,
    _Step.manual when _jmap =>
      _password.text.isNotEmpty && _jmapServer.text.trim().isNotEmpty,
    _Step.manual =>
      _password.text.isNotEmpty &&
          _username.text.trim().isNotEmpty &&
          _imapHost.text.trim().isNotEmpty &&
          _smtpHost.text.trim().isNotEmpty &&
          validPort(_imapPort.text) != null &&
          validPort(_smtpPort.text) != null,
  };

  /// A port field holds something that isn't a port.
  bool get _badPort => [
    _imapPort,
    _smtpPort,
  ].any((c) => c.text.trim().isNotEmpty && validPort(c.text) == null);

  OAuthProviderInfo? _oauthInfo(String id) =>
      widget.source.oauthProviders.where((p) => p.id == id).firstOrNull;

  /// "Microsoft", "Google": as the provider calls itself.
  String _oauthName(String id) =>
      _oauthInfo(id)?.name ??
      switch (id) {
        'microsoft' => 'Microsoft',
        'google' => 'Google',
        _ => id,
      };

  /// The client of the person's own, from Advanced; null for the build's.
  OAuthClientConfig? get _ownClient {
    final id = _clientId.text.trim();
    if (id.isEmpty || !(_oauthInfo(_oauth ?? '')?.ownClient ?? true)) {
      return null;
    }
    String? opt(TextEditingController c) =>
        c.text.trim().isEmpty ? null : c.text.trim();
    return OAuthClientConfig(
      clientId: id,
      tenant: opt(_tenant),
      clientSecret: opt(_clientSecret),
    );
  }

  /// This build signs in with the provider, or a client ID was given.
  bool get _oauthAvailable =>
      (_oauthInfo(_oauth ?? '')?.builtIn ?? false) || _ownClient != null;

  void _go(_Step step) => setState(() {
    _step = step;
    _welcome = false;
    _error = null;
    _certificate = null;
  });

  /// Step 1: look the address up.
  Future<void> _lookUp() async {
    if (!_emailReady || _busy) return;
    final address = _email.text.trim();
    setState(() => _busy = true);
    FoundSettings? found;
    try {
      found = await widget.source.discoverSettings(address);
    } catch (_) {
      // Looking up is only a shortcut: if it fails, the servers are typed in.
      found = null;
    }
    if (!mounted) return;
    // The address changed while looking up: what was found is another
    // one's, so it is dropped and Continue looks the new one up.
    if (_email.text.trim() != address) {
      setState(() => _busy = false);
      return;
    }
    // Providers that sign in with their own page: Microsoft always (it
    // takes no passwords any more), Google when this build can.
    final oauth = found?.oauth;
    final useOAuth =
        oauth != null &&
        (oauth == 'microsoft' || (_oauthInfo(oauth)?.builtIn ?? false));
    setState(() {
      _busy = false;
      _found = found;
      _foundFor = address;
      _notFound = found == null;
      _fillServers(found);
      _oauth = useOAuth ? oauth : null;
      _step = useOAuth
          ? _Step.oauth
          : found == null
          ? _Step.manual
          : _Step.found;
      _error = null;
      _certificate = null;
    });
  }

  void _fillServers(FoundSettings? s) {
    _filledFor = _email.text.trim();
    _forAddress();
    _username.text = s?.username ?? _email.text.trim();
    _imapHost.text = s?.imap.host ?? 'imap.$_domain';
    _imapPort.text = '${s?.imap.port ?? 993}';
    _imapSecurity = s?.imap.security ?? ServerSecurity.tls;
    _smtpHost.text = s?.smtp.host ?? 'smtp.$_domain';
    _smtpPort.text = '${s?.smtp.port ?? 465}';
    _smtpSecurity = s?.smtp.security ?? ServerSecurity.tls;
    _jmapServer.text = s?.jmapUrl ?? 'jmap.$_domain';
    _jmap = s?.jmapUrl != null;
  }

  /// Drops the password typed for another address.
  void _forAddress() {
    final address = _email.text.trim();
    if (_passwordFor != address) _password.clear();
    _passwordFor = address;
  }

  /// "Or start from": Outlook signs in on Microsoft's page, Gmail on
  /// Google's when this build can (else with an app password), iCloud and
  /// Fastmail ask for their app password right away.
  void _startFrom(int i) => switch (i) {
    0 when _oauthInfo('google')?.builtIn ?? false => _pickOAuth('google'),
    0 => _pick(MailProvider.gmail),
    1 => _pickOAuth('microsoft'),
    2 => _pick(MailProvider.icloud),
    _ => _pick(MailProvider.fastmail),
  };

  static const _startFromLabels = ['Gmail', 'Outlook', 'iCloud', 'Fastmail'];

  void _pickOAuth(String provider) {
    _oauth = provider;
    _go(_Step.oauth);
  }

  void _pick(MailProvider provider) {
    _provider = provider;
    _password.clear();
    _go(_Step.provider);
  }

  /// Back to the address. Whatever password is in the field was typed for
  /// the address shown with it, so it is kept for that address only.
  void _back() {
    _passwordFor = _email.text.trim();
    _go(_Step.email);
  }

  /// The manual form keeps what was typed in it for this address; for
  /// another one (back, a new address) it starts again from that one.
  void _manual() {
    _forAddress();
    final address = _email.text.trim();
    if (_foundFor != address) _found = null;
    if (_imapHost.text.isEmpty || _filledFor != address) _fillServers(_found);
    _go(_Step.manual);
  }

  /// From a sign-in page this build can't offer: the servers by hand, for
  /// an app password or an organization that still takes passwords. The
  /// provider's servers when the lookup found them, else Microsoft's.
  void _manualWithPassword() {
    _forAddress();
    if (_foundFor != _email.text.trim()) _found = null;
    _fillServers(_found);
    if (_found == null && _oauth == 'microsoft') {
      _imapHost.text = 'outlook.office365.com';
      _imapPort.text = '993';
      _imapSecurity = ServerSecurity.tls;
      _smtpHost.text = 'smtp.office365.com';
      _smtpPort.text = '587';
      _smtpSecurity = ServerSecurity.startTls;
      _jmap = false;
    }
    _notFound = false;
    _go(_Step.manual);
  }

  void _submit() => switch (_step) {
    _Step.email => _lookUp(),
    _Step.oauth => _connectOAuth(),
    _ => _connect(),
  };

  /// Trusts the certificate just refused, for this account, and tries
  /// again.
  void _trustAndRetry() {
    final cert = _certificate;
    if (cert == null || _busy) return;
    _trusted
      ..removeWhere((t) => t.host == cert.host)
      ..add(cert.trusted);
    _connect();
  }

  void _failed(Object e) {
    if (!mounted) return;
    // What went wrong sits under the button, often below the fold of a
    // long form: bring it into view, or "Verify and connect" looks like it
    // did nothing. Screen readers hear it from the view's live region.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final there = _errorKey.currentContext;
      if (!mounted || there == null) return;
      final instant = reduceMotion(context);
      Scrollable.ensureVisible(
        there,
        alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
        duration: instant ? Duration.zero : PiumaMotion.move,
        curve: PiumaMotion.curve,
      );
    });
    setState(() {
      if (e is AddAccountException) {
        _error = e.error;
        _certificate = e.certificate;
      } else {
        // A Keystore that refused the password, a plugin missing: still
        // said, never a silent stop.
        _error = AddAccountError.other;
        _certificate = null;
      }
    });
  }

  /// Opens the provider's page in the browser and waits for the person
  /// to sign in there.
  Future<void> _connectOAuth() async {
    final provider = _oauth;
    if (provider == null || !_ready || _busy) return;
    setState(() {
      _busy = true;
      _error = null;
      _certificate = null;
    });
    try {
      final account = await widget.source.addOAuthAccount(
        provider: provider,
        name: _name.text.trim().isEmpty
            ? (provider == 'google' ? 'Gmail' : 'Outlook')
            : _name.text.trim(),
        email: _email.text.trim(),
        senderName: _sender.text.trim(),
        color: _color,
        client: _ownClient,
      );
      final found = await _lookForSpace(account);
      if (mounted) {
        setState(() {
          _added = account;
          _space = found;
        });
      }
    } catch (e) {
      _failed(e);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// From "Account connected" back to an empty address, for the next one.
  void _another() {
    for (final c in [_email, _password, _username, _name, _sender]) {
      c.clear();
    }
    setState(() {
      _added = null;
      _found = null;
      _provider = null;
      _oauth = null;
      _trusted.clear();
      _notFound = false;
      _spaceLookupFailed = false;
      _retryingSpace = false;
      _color = _freeColor();
    });
    _go(_Step.email);
  }

  Future<void> _connect() async {
    if (!_ready || _busy) return;
    setState(() {
      _busy = true;
      _error = null;
      _certificate = null;
    });
    final provider = _step == _Step.provider ? _provider : null;
    if (provider != null) return _connectProvider(provider);
    final jmapUrl = switch (_step) {
      _Step.found => _found?.jmapUrl,
      _Step.manual when _jmap => jmapSessionUrl(_jmapServer.text),
      _ => null,
    };
    try {
      final account = jmapUrl != null
          ? await widget.source.addJmapAccount(
              // Unnamed, it goes by its address: never a vague "Mail".
              name: _name.text.trim().isEmpty
                  ? _email.text.trim()
                  : _name.text.trim(),
              email: _email.text.trim(),
              senderName: _sender.text.trim(),
              color: _color,
              sessionUrl: jmapUrl.trim(),
              password: _password.text,
              trusted: List.of(_trusted),
            )
          : await widget.source.addImapAccount(
              // Unnamed, it goes by its address: never a vague "Mail".
              name: _name.text.trim().isEmpty
                  ? _email.text.trim()
                  : _name.text.trim(),
              email: _email.text.trim(),
              senderName: _sender.text.trim(),
              color: _color,
              host: _imapHost.text.trim(),
              port: validPort(_imapPort.text)!,
              security: _imapSecurity,
              username: _username.text.trim(),
              password: _password.text,
              smtp: MailServer(
                _smtpHost.text.trim(),
                validPort(_smtpPort.text)!,
                _smtpSecurity,
              ),
              trusted: List.of(_trusted),
            );
      final found = await _lookForSpace(account);
      if (mounted) {
        setState(() {
          _added = account;
          _space = found;
          _password.clear();
        });
      }
    } catch (e) {
      _failed(e);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Connects with a provider's own servers and its app password.
  Future<void> _connectProvider(MailProvider p) async {
    final name = _name.text.trim().isEmpty ? p.label : _name.text.trim();
    final email = _email.text.trim();
    final password = p.password(_password.text);
    try {
      final account = p.jmapUrl != null
          ? await widget.source.addJmapAccount(
              name: name,
              email: email,
              color: _color,
              sessionUrl: p.jmapUrl!,
              password: password,
              apiToken: true,
            )
          : await widget.source.addImapAccount(
              name: name,
              email: email,
              color: _color,
              host: p.imap!.host,
              port: p.imap!.port,
              security: p.imap!.security,
              username: email,
              password: password,
              smtp: p.smtp,
              trusted: List.of(_trusted),
            );
      final found = await _lookForSpace(account);
      if (mounted) {
        setState(() {
          _added = account;
          _space = found;
          _password.clear();
        });
      }
    } catch (e) {
      _failed(e);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// For reports: the step in front.
  String get _reportName {
    if (_scanning) return 'Add account › Scan code';
    if (_added != null) return 'Add account › Connected';
    final step = switch (_step) {
      _Step.email => null,
      _Step.found => 'Found settings',
      _Step.manual => 'Manual setup',
      _Step.provider => _provider?.label,
      _Step.oauth => 'Sign in with ${_oauthName(_oauth ?? '')}',
    };
    return step == null ? 'Add account' : 'Add account › $step';
  }

  @override
  Widget build(BuildContext context) => ReportScreen(
    name: _reportName,
    child: Builder(builder: _screen),
  );

  Widget _screen(BuildContext context) => LayoutBuilder(
    builder: (context, box) {
      final phone = box.maxWidth < phoneWidth;
      if (_scanning) {
        return ScanPairScreen(
          source: widget.source,
          scanner: widget.scanner,
          onSignIn: () => setState(() {
            _scanning = false;
            _joining = true;
            _welcome = false;
          }),
          onBack: () => setState(() => _scanning = false),
          onJoined: (account) => setState(() {
            _scanning = false;
            _added = account;
            _pairedByCode = true;
          }),
        );
      }
      if (_pairedByCode && _added != null) {
        return PairScreen(
          source: widget.source,
          account: _added!,
          found: null,
          paired: true,
          phone: phone,
          now: widget.now,
          onDone: () => widget.onDone(_added!),
          onSkip: () {},
        );
      }
      if ((_added, _space) case (final account?, final found?)) {
        return PairScreen(
          source: widget.source,
          account: account,
          found: found,
          phone: phone,
          now: widget.now,
          onDone: () => widget.onDone(account),
          onSkip: () => setState(() {
            _space = null;
            _joining = false;
          }),
        );
      }
      return phone ? _phone(context) : _desktop(context);
    },
  );

  Widget _desktop(BuildContext context) {
    final c = PiumaTheme.of(context);
    // The brand and the card scroll together: in a short window nothing
    // passes under the brand, and the card's foot is reached in full.
    const pad = EdgeInsets.symmetric(horizontal: 32, vertical: 28);
    const brandGap = 24.0;
    return Scaffold(
      backgroundColor: c.bg,
      body: LayoutBuilder(
        builder: (context, box) {
          // Under [_twoColumns] the accounts go below the form, not beside.
          final beside = box.maxWidth >= _twoColumns;
          final width =
              min(980.0, box.maxWidth - pad.horizontal) -
              (beside ? _panelWidth : 0);
          final side = width < 600 ? 32.0 : 48.0;
          final inset = EdgeInsets.fromLTRB(side, 40, side, 36);
          final narrow = width - inset.horizontal < _oneLine;
          final form = CallbackShortcuts(
            bindings: {
              const SingleActivator(LogicalKeyboardKey.escape): () {
                if (_step != _Step.email) _back();
              },
            },
            child: PiumaEnter(
              key: ValueKey(_added?.id ?? _step),
              child: Padding(
                padding: inset,
                child: _added == null
                    ? _form(context, narrow: narrow)
                    : _desktopConnected(context, _added!),
              ),
            ),
          );
          final accounts = _AccountsPanel(
            accounts: widget.source.accounts,
            below: !beside,
            side: side,
          );
          return SingleChildScrollView(
            padding: pad,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const PiumaBrand(size: _brandSize),
                const SizedBox(height: brandGap),
                ConstrainedBox(
                  // What's left under the brand: the card sits in its middle
                  // while it fits, as before.
                  constraints: BoxConstraints(
                    minHeight: max(
                      0.0,
                      box.maxHeight -
                          pad.vertical -
                          _brandSize * 1.45 -
                          2 * brandGap,
                    ),
                  ),
                  child: Center(
                    child: PiumaEnter(
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(maxWidth: 980),
                        child: Container(
                          clipBehavior: Clip.antiAlias,
                          decoration: BoxDecoration(
                            color: c.surface,
                            borderRadius: BorderRadius.circular(
                              PiumaRadius.panel,
                            ),
                          ),
                          // In front, so the accounts panel can't cover it.
                          foregroundDecoration: BoxDecoration(
                            border: Border.all(color: c.line),
                            borderRadius: BorderRadius.circular(
                              PiumaRadius.panel,
                            ),
                          ),
                          child: beside
                              ? IntrinsicHeight(
                                  child: Row(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.stretch,
                                    children: [
                                      Expanded(child: form),
                                      SizedBox(
                                        width: _panelWidth,
                                        child: accounts,
                                      ),
                                    ],
                                  ),
                                )
                              : Column(
                                  crossAxisAlignment:
                                      CrossAxisAlignment.stretch,
                                  children: [form, accounts],
                                ),
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          );
        },
      ),
    );
  }

  /// The brand's wordmark on the desktop pages; its tile is 1.45 times it.
  static const _brandSize = 18.0;

  /// The window from which the accounts sit beside the form.
  static const _twoColumns = 800.0;
  static const _panelWidth = 340.0;

  /// The form from which a server, its port and its security share a line.
  static const _oneLine = 480.0;

  Widget _form(BuildContext context, {required bool narrow}) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final (step, title) = switch (_step) {
      _Step.email => (1, l.whatsYourEmail),
      _Step.found => (2, l.weFoundSettings),
      _Step.manual => (2, l.setUpManually),
      _Step.provider => (2, _provider!.title(l)),
      _Step.oauth => (2, l.oauthSignInWith(_oauthName(_oauth!))),
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            if (_step != _Step.email) ...[
              _TextLink(label: l.back, onTap: _back),
              Text(
                ' · ',
                style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
              ),
            ],
            Text(
              '${l.addAccount} · ${l.stepOf(step, 3)}',
              style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
            ),
          ],
        ),
        const SizedBox(height: 8),
        Text(
          title,
          style: TextStyle(
            fontSize: 30,
            height: 1.1,
            fontWeight: FontWeight.w600,
            letterSpacing: -0.9,
            color: c.fg,
          ),
        ),
        const SizedBox(height: 8),
        ...switch (_step) {
          _Step.email => _emailStep(context),
          _Step.found => _foundStep(context),
          _Step.manual => _manualStep(context, narrow: narrow),
          _Step.provider => _providerStep(context),
          _Step.oauth => _oauthStep(context),
        },
        const SizedBox(height: 24),
        _actions(context, narrow: narrow),
        if (_error != null) ...[
          const SizedBox(height: 14),
          Column(
            key: _errorKey,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              AccountErrorView(
                error: _error!,
                certificate: _certificate,
                onTrust: _busy ? null : _trustAndRetry,
              ),
              _reportLink(context),
            ],
          ),
        ],
      ],
    );
  }

  List<Widget> _emailStep(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return [
      Text(
        l.findSettingsHint,
        style: TextStyle(fontSize: PiumaFontSize.body, color: c.muted),
      ),
      const SizedBox(height: 24),
      PiumaTextField(
        label: l.emailAddress,
        controller: _email,
        autofocus: true,
        keyboardType: TextInputType.emailAddress,
        autofillHints: const [AutofillHints.email],
        onSubmitted: (_) => _submit(),
      ),
      ..._startFromGrid(context),
    ];
  }

  List<Widget> _startFromGrid(BuildContext context, {bool phone = false}) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return [
      SizedBox(height: phone ? 28 : 20),
      Text(
        l.orStartFrom,
        style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
      ),
      const SizedBox(height: 10),
      ProviderGrid(
        labels: _startFromLabels,
        phone: phone,
        onPick: _busy ? (_) {} : _startFrom,
      ),
      if (_firstRun) ...[
        SizedBox(height: phone ? 22 : 18),
        if (_joining)
          Text(
            l.pairAlreadyOn,
            textAlign: phone ? TextAlign.center : TextAlign.start,
            style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
          )
        else
          Align(
            alignment: phone
                ? Alignment.center
                : AlignmentDirectional.centerStart,
            child: _TextLink(label: l.pairAlready, onTap: _alreadyUse),
          ),
      ],
    ];
  }

  /// A provider's steps for its app password, the address and the
  /// password.
  List<Widget> _providerStep(BuildContext context) {
    final l = AppLocalizations.of(context);
    final p = _provider!;
    return [
      const SizedBox(height: 4),
      ProviderSteps(provider: p),
      const SizedBox(height: 20),
      PiumaTextField(
        label: l.emailAddress,
        controller: _email,
        autofocus: !_emailReady,
        keyboardType: TextInputType.emailAddress,
        autofillHints: const [AutofillHints.email],
        onSubmitted: (_) => _submit(),
      ),
      const SizedBox(height: 16),
      _passwordField(
        context,
        autofocus: _emailReady,
        label: p.passwordLabel(l),
        mono: true,
        hint: p.example,
      ),
    ];
  }

  /// A provider's own sign-in page: the address, what happens next, and
  /// a client ID of the person's own under Advanced.
  List<Widget> _oauthStep(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final id = _oauth!;
    final name = _oauthName(id);
    final info = _oauthInfo(id);
    final builtIn = info?.builtIn ?? false;
    final ownClient = info?.ownClient ?? true;
    final muted = TextStyle(
      fontSize: PiumaFontSize.small,
      height: 1.4,
      color: c.muted,
    );
    // Without a client of the build's (the case of any build whose
    // maintainer hasn't registered one yet, official or a fork's) the page
    // says so plainly, and points to the way in that works today.
    final appPasswords = info?.appPasswords ?? id == 'google';
    return [
      ListenableBuilder(
        listenable: _clientId,
        builder: (context, _) => Text(
          builtIn || _ownClient != null
              ? l.oauthLead(name)
              : l.oauthNotYet(name),
          style: TextStyle(
            fontSize: PiumaFontSize.body,
            height: 1.45,
            color: c.muted,
          ),
        ),
      ),
      if (!builtIn && !appPasswords) ...[
        const SizedBox(height: 12),
        Text(l.oauthMicrosoftNoClient, style: muted),
      ],
      const SizedBox(height: 20),
      PiumaTextField(
        label: l.emailAddress,
        controller: _email,
        autofocus: !_emailReady,
        keyboardType: TextInputType.emailAddress,
        autofillHints: const [AutofillHints.email],
        onSubmitted: (_) => _submit(),
      ),
      const SizedBox(height: 8),
      Wrap(
        spacing: 16,
        children: [
          if (id == 'google' || !builtIn)
            SizedBox(
              height: 44,
              child: Align(
                widthFactor: 1,
                child: _TextLink(
                  label: l.oauthUseAppPassword,
                  onTap: id == 'google'
                      ? () => _pick(MailProvider.gmail)
                      : _manualWithPassword,
                ),
              ),
            ),
          if (ownClient)
            SizedBox(
              height: 44,
              child: Align(
                widthFactor: 1,
                child: _TextLink(
                  label: l.oauthAdvanced,
                  onTap: () => setState(() => _advanced = !_advanced),
                ),
              ),
            ),
        ],
      ),
      if (!ownClient) Text(l.oauthOwnClientNotHere(name), style: muted),
      if (ownClient &&
          (_advanced || (!builtIn && _clientId.text.isNotEmpty))) ...[
        PiumaEnter(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(l.oauthAdvancedHint(name), style: muted),
              const SizedBox(height: 12),
              PiumaTextField(
                label: l.oauthClientId,
                controller: _clientId,
                mono: true,
                onSubmitted: (_) => _submit(),
              ),
              if (info?.hasTenant ?? id == 'microsoft') ...[
                const SizedBox(height: 12),
                PiumaTextField(
                  label: l.oauthTenant,
                  controller: _tenant,
                  mono: true,
                  hint: 'common',
                  onSubmitted: (_) => _submit(),
                ),
              ],
              if (id == 'google') ...[
                const SizedBox(height: 12),
                PiumaTextField(
                  label: l.oauthClientSecret,
                  controller: _clientSecret,
                  mono: true,
                  onSubmitted: (_) => _submit(),
                ),
              ],
            ],
          ),
        ),
      ],
    ];
  }

  /// "A port is a number from 1 to 65535", while one isn't.
  Widget _portWarning(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([_imapPort, _smtpPort]),
      builder: (context, _) => _badPort
          ? Padding(
              padding: const EdgeInsets.fromLTRB(4, 8, 4, 0),
              child: Text(
                l.errorPort,
                style: TextStyle(
                  fontSize: PiumaFontSize.label,
                  color: c.danger,
                ),
              ),
            )
          : const SizedBox.shrink(),
    );
  }

  List<Widget> _foundStep(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final found = _found!;
    return [
      Row(
        children: [
          PiumaIconView(PiumaIcon.check, size: 15, color: c.ok),
          const SizedBox(width: 6),
          Text(
            _email.text.trim(),
            style: TextStyle(fontSize: PiumaFontSize.medium, color: c.ok),
          ),
        ],
      ),
      if (found.source == SettingsSource.guessed) ...[
        const SizedBox(height: 6),
        Text(
          l.guessedSettings,
          style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
        ),
      ],
      const SizedBox(height: 24),
      _ServerSummary(found: found),
      const SizedBox(height: 24),
      Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Expanded(flex: 11, child: _passwordField(context, autofocus: true)),
          const SizedBox(width: 16),
          Expanded(flex: 9, child: _accountNameField(context)),
        ],
      ),
      const SizedBox(height: 16),
      _senderField(context),
      const SizedBox(height: 14),
      _ColorPicker(
        value: _color,
        onChanged: (col) => setState(() => _color = col),
      ),
    ];
  }

  List<Widget> _manualStep(BuildContext context, {required bool narrow}) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    const gap = SizedBox(height: 16);
    Widget serverRow(
      String label,
      TextEditingController host,
      TextEditingController port,
      ServerSecurity security,
      ValueChanged<ServerSecurity> onSecurity,
    ) {
      final where = [
        Expanded(
          child: PiumaTextField(
            label: label,
            controller: host,
            mono: true,
            onSubmitted: (_) => _submit(),
          ),
        ),
        const SizedBox(width: 12),
        SizedBox(
          width: 84,
          child: PiumaTextField(
            label: l.port,
            controller: port,
            mono: true,
            keyboardType: TextInputType.number,
            onSubmitted: (_) => _submit(),
          ),
        ),
      ];
      final picker = SecurityPicker(value: security, onChanged: onSecurity);
      if (narrow) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(crossAxisAlignment: CrossAxisAlignment.end, children: where),
            const SizedBox(height: 12),
            picker,
          ],
        );
      }
      return Row(
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [...where, const SizedBox(width: 12), picker],
      );
    }

    final head = [
      Text(
        _notFound ? l.settingsNotFound : _email.text.trim(),
        style: TextStyle(fontSize: PiumaFontSize.medium, color: c.muted),
      ),
      const SizedBox(height: 24),
      ProtocolPicker(jmap: _jmap, onChanged: _pickProtocol),
      gap,
    ];
    final names = [
      Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Expanded(child: _accountNameField(context)),
          const SizedBox(width: 16),
          Expanded(child: _senderField(context)),
        ],
      ),
      const SizedBox(height: 14),
      _ColorPicker(
        value: _color,
        onChanged: (col) => setState(() => _color = col),
      ),
    ];
    if (_jmap) {
      return [
        ...head,
        PiumaTextField(
          label: l.jmapServer,
          controller: _jmapServer,
          mono: true,
          onSubmitted: (_) => _submit(),
        ),
        const SizedBox(height: 6),
        Text(
          l.jmapServerHint,
          style: TextStyle(fontSize: PiumaFontSize.label, color: c.muted),
        ),
        gap,
        _passwordField(context),
        const SizedBox(height: 6),
        Text(
          l.jmapSignsIn,
          style: TextStyle(fontSize: PiumaFontSize.label, color: c.muted),
        ),
        gap,
        ...names,
      ];
    }
    return [
      ...head,
      serverRow(
        l.imapServer,
        _imapHost,
        _imapPort,
        _imapSecurity,
        (s) => setState(() {
          _imapSecurity = s;
          _imapPort.text = s == ServerSecurity.tls ? '993' : '143';
        }),
      ),
      gap,
      serverRow(
        l.smtpServer,
        _smtpHost,
        _smtpPort,
        _smtpSecurity,
        (s) => setState(() {
          _smtpSecurity = s;
          _smtpPort.text = s == ServerSecurity.tls ? '465' : '587';
        }),
      ),
      _portWarning(context),
      gap,
      Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Expanded(
            child: PiumaTextField(
              label: l.username,
              controller: _username,
              onSubmitted: (_) => _submit(),
            ),
          ),
          const SizedBox(width: 16),
          Expanded(child: _passwordField(context)),
        ],
      ),
      const SizedBox(height: 6),
      Text(
        l.usedForBoth,
        style: TextStyle(fontSize: PiumaFontSize.label, color: c.muted),
      ),
      gap,
      ...names,
    ];
  }

  void _pickProtocol(bool jmap) => setState(() {
    _jmap = jmap;
    _error = null;
  });

  Widget _passwordField(
    BuildContext context, {
    bool autofocus = false,
    String? label,
    bool mono = false,
    String? hint,
  }) {
    final l = AppLocalizations.of(context);
    return PiumaTextField(
      label: label ?? l.password,
      controller: _password,
      obscure: !_showPassword,
      autofocus: autofocus,
      mono: mono,
      hint: hint,
      autofillHints: const [AutofillHints.password],
      onSubmitted: (_) => _submit(),
      trailing: PiumaButton(
        label: _showPassword ? l.hide : l.show,
        kind: PiumaButtonKind.tertiary,
        size: PiumaButtonSize.compact,
        onPressed: () => setState(() => _showPassword = !_showPassword),
      ),
    );
  }

  Widget _accountNameField(BuildContext context) {
    final l = AppLocalizations.of(context);
    return PiumaTextField(
      label: l.accountName,
      controller: _name,
      onSubmitted: (_) => _submit(),
      leading: Container(
        width: 10,
        height: 10,
        decoration: BoxDecoration(color: _color, shape: BoxShape.circle),
      ),
    );
  }

  Widget _senderField(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        PiumaTextField(
          label: l.yourName,
          controller: _sender,
          autofillHints: const [AutofillHints.name],
          onSubmitted: (_) => _submit(),
        ),
        const SizedBox(height: 6),
        Text(
          l.yourNameHint,
          style: TextStyle(fontSize: PiumaFontSize.label, color: c.muted),
        ),
      ],
    );
  }

  (String, String) _actionLabels(AppLocalizations l) => switch (_step) {
    _Step.email => (l.continueAction, l.lookingUp),
    _Step.found => (l.connect, l.connecting),
    _Step.manual => (l.verifyAndConnect, l.connecting),
    _Step.provider => (l.connect, l.connecting),
    _Step.oauth => (l.oauthSignInWith(_oauthName(_oauth!)), l.oauthWaiting),
  };

  Widget _actions(BuildContext context, {required bool narrow}) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final (label, busyLabel) = _actionLabels(l);
    final buttons = [
      ListenableBuilder(
        listenable: Listenable.merge(_controllers),
        builder: (context, _) => PiumaButton(
          label: _busy ? busyLabel : label,
          size: PiumaButtonSize.touch,
          onPressed: _ready && !_busy ? _submit : null,
        ),
      ),
      if (_step == _Step.oauth && _busy)
        PiumaButton(
          label: l.cancel,
          kind: PiumaButtonKind.tertiary,
          size: PiumaButtonSize.touch,
          onPressed: widget.source.cancelOAuth,
        ),
      if (_step == _Step.email || _step == _Step.found)
        ListenableBuilder(
          listenable: _email,
          builder: (context, _) => PiumaButton(
            label: l.setUpManually,
            kind: PiumaButtonKind.tertiary,
            size: PiumaButtonSize.touch,
            onPressed: _emailReady && !_busy ? _manual : null,
          ),
        ),
      if (widget.onCancel != null && _step == _Step.email)
        PiumaButton(
          label: l.notNow,
          kind: PiumaButtonKind.tertiary,
          size: PiumaButtonSize.touch,
          onPressed: widget.onCancel,
        ),
    ];
    // In a narrow card the buttons take a second line if they need it, and
    // the key's hint gives way.
    if (narrow || _step == _Step.email) {
      return Wrap(spacing: 12, runSpacing: 8, children: buttons);
    }
    return Row(
      children: [
        for (final b in buttons) ...[b, const SizedBox(width: 12)],
        Expanded(
          child: Text.rich(
            TextSpan(
              children: [
                TextSpan(
                  text: '↵ ',
                  style: TextStyle(fontFamily: PiumaFonts.mono),
                ),
                TextSpan(text: l.enterToConnect),
              ],
            ),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            textAlign: TextAlign.end,
            style: TextStyle(fontSize: PiumaFontSize.label, color: c.muted),
          ),
        ),
      ],
    );
  }

  /// The phone `Onboarding` pages: one step per screen, "‹ Back" and the
  /// step on top, the main action at the foot.
  Widget _phone(BuildContext context) {
    final c = PiumaTheme.of(context);
    final VoidCallback? back = _welcome
        ? null
        : switch (_step) {
            _Step.email =>
              _firstRun
                  ? () => setState(() {
                      _welcome = true;
                      _joining = false;
                    })
                  : widget.onCancel,
            _ => _back,
          };
    return PopScope(
      // System Back walks the steps back; from the address it leaves.
      // Once connected there is nothing to go back to.
      canPop:
          _added == null &&
          (back == null || (_step == _Step.email && !_firstRun)),
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) back?.call();
      },
      child: Scaffold(
        backgroundColor: c.surface,
        body: SafeArea(
          child: PiumaEnter(
            key: ValueKey(_added?.id ?? (_welcome ? null : _step)),
            child: _added != null
                ? _phoneConnected(context, _added!)
                : _welcome
                ? _phoneWelcome(context)
                : _phoneStep(context, back),
          ),
        ),
      ),
    );
  }

  Widget _spaceLookupNotice(BuildContext context, MailAccount account) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Semantics(
      liveRegion: true,
      child: Container(
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(
          color: c.warnSoft,
          border: Border.all(color: c.warnLine),
          borderRadius: BorderRadius.circular(PiumaRadius.card),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                PiumaIconView(PiumaIcon.warning, size: 18, color: c.warn),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        l.syncLookupFailedTitle,
                        style: PiumaType.body.copyWith(
                          fontWeight: FontWeight.w600,
                          color: c.fg,
                        ),
                      ),
                      const SizedBox(height: 4),
                      Text(
                        l.syncLookupFailedBody(bidiArg(context, account.email)),
                        style: PiumaType.small.copyWith(color: c.muted),
                      ),
                    ],
                  ),
                ),
              ],
            ),
            const SizedBox(height: 10),
            Align(
              alignment: AlignmentDirectional.centerEnd,
              child: PiumaButton(
                label: l.syncRetry,
                kind: PiumaButtonKind.secondary,
                size: PiumaButtonSize.compact,
                onPressed: _retryingSpace ? null : _retrySpaceLookup,
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// Step 3 on the desktop: "Account connected" in the form's place.
  Widget _desktopConnected(BuildContext context, MailAccount account) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          '${l.addAccount} · ${l.stepOf(3, 3)}',
          style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
        ),
        const SizedBox(height: 18),
        _Connected(source: widget.source, account: account),
        if (_spaceLookupFailed) ...[
          const SizedBox(height: 18),
          _spaceLookupNotice(context, account),
        ],
        const SizedBox(height: 28),
        Wrap(
          spacing: 12,
          runSpacing: 8,
          children: [
            PiumaButton(
              label: l.goToInbox,
              size: PiumaButtonSize.touch,
              onPressed: () => widget.onDone(account),
            ),
            PiumaButton(
              label: l.addAnotherAccount,
              kind: PiumaButtonKind.tertiary,
              size: PiumaButtonSize.touch,
              onPressed: _another,
            ),
          ],
        ),
      ],
    );
  }

  /// Step 3 on the phone, as `OnboardingDone`: the account and its first
  /// download in the middle, Go to inbox at the foot.
  Widget _phoneConnected(BuildContext context, MailAccount account) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(24, 4, 24, 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SizedBox(
            height: 44,
            child: Align(
              alignment: AlignmentDirectional.centerEnd,
              child: Text(
                l.stepOf(3, 3),
                style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
              ),
            ),
          ),
          Expanded(
            child: Center(
              child: SingleChildScrollView(
                padding: const EdgeInsets.only(bottom: 30),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    _Connected(source: widget.source, account: account),
                    if (_spaceLookupFailed) ...[
                      const SizedBox(height: 18),
                      _spaceLookupNotice(context, account),
                    ],
                  ],
                ),
              ),
            ),
          ),
          PiumaButton(
            label: l.goToInbox,
            size: PiumaButtonSize.large,
            onPressed: () => widget.onDone(account),
          ),
          const SizedBox(height: 8),
          PiumaButton(
            label: l.addAnotherAccount,
            kind: PiumaButtonKind.tertiary,
            size: PiumaButtonSize.large,
            onPressed: _another,
          ),
        ],
      ),
    );
  }

  /// "I already use Piuma": scans a linked device's code where there is a
  /// camera, else signs in to the mailbox that holds the space.
  void _alreadyUse() => setState(() {
    if (widget.source.canScan) {
      _scanning = true;
    } else {
      _joining = true;
      _welcome = false;
    }
  });

  Widget _phoneWelcome(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(24, 24, 24, 20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(
            child: Column(
              mainAxisAlignment: MainAxisAlignment.center,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const PiumaBrand(size: 44, stacked: true),
                const SizedBox(height: 14),
                Text(
                  l.motto,
                  style: TextStyle(
                    fontSize: 22,
                    height: 1.2,
                    fontWeight: FontWeight.w500,
                    letterSpacing: -0.44,
                    color: c.fg,
                  ),
                ),
                const SizedBox(height: 14),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 300),
                  child: Text(
                    l.welcomeLead,
                    style: TextStyle(
                      fontSize: PiumaFontSize.large,
                      height: 1.45,
                      color: c.muted,
                    ),
                  ),
                ),
              ],
            ),
          ),
          PiumaButton(
            label: l.addAccount,
            size: PiumaButtonSize.large,
            onPressed: () => _go(_Step.email),
          ),
          const SizedBox(height: 10),
          PiumaButton(
            label: l.pairAlreadyShort,
            kind: PiumaButtonKind.secondary,
            size: PiumaButtonSize.large,
            onPressed: _alreadyUse,
          ),
          const SizedBox(height: 14),
          Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              PiumaIconView(PiumaIcon.lock, size: 14, color: c.muted),
              const SizedBox(width: 7),
              Text(
                l.staysOnDevice,
                style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _phoneStep(BuildContext context, VoidCallback? back) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final (step, title) = switch (_step) {
      _Step.email => (1, l.whatsYourEmail),
      _Step.found => (2, l.weFoundSettings),
      _Step.manual => (2, l.setUpManually),
      _Step.provider => (2, _provider!.title(l)),
      _Step.oauth => (2, l.oauthSignInWith(_oauthName(_oauth!))),
    };
    final (label, busyLabel) = _actionLabels(l);
    final action = ListenableBuilder(
      listenable: Listenable.merge(_controllers),
      builder: (context, _) => PiumaButton(
        label: _busy ? busyLabel : label,
        size: PiumaButtonSize.large,
        onPressed: _ready && !_busy ? _submit : null,
      ),
    );
    final titleStyle = TextStyle(
      fontSize: _step == _Step.email ? 28 : 26,
      height: 1.12,
      fontWeight: FontWeight.w600,
      letterSpacing: -0.8,
      color: c.fg,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
          child: Row(
            children: [
              if (back != null)
                PiumaPressable(
                  onTap: back,
                  semanticLabel: l.back,
                  child: SizedBox(
                    height: 44,
                    child: Padding(
                      padding: const EdgeInsetsDirectional.fromSTEB(
                        4,
                        0,
                        10,
                        0,
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          PiumaIconView(
                            PiumaIcon.chevronLeft,
                            size: 22,
                            color: c.accentText,
                          ),
                          const SizedBox(width: 2),
                          ExcludeSemantics(
                            child: Text(
                              l.back,
                              style: TextStyle(
                                fontSize: PiumaFontSize.large,
                                color: c.accentText,
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                )
              else
                const SizedBox(height: 44),
              const Spacer(),
              Padding(
                padding: const EdgeInsetsDirectional.only(end: 14),
                child: Text(
                  l.stepOf(step, 3),
                  style: TextStyle(
                    fontSize: PiumaFontSize.small,
                    color: c.muted,
                  ),
                ),
              ),
            ],
          ),
        ),
        Expanded(
          child: SingleChildScrollView(
            keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
            padding: const EdgeInsets.fromLTRB(24, 8, 24, 20),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (_step == _Step.found) ...[
                  Row(
                    children: [
                      PiumaIconView(PiumaIcon.check, size: 15, color: c.ok),
                      const SizedBox(width: 6),
                      Flexible(
                        child: Text(
                          _email.text.trim(),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: PiumaFontSize.small,
                            fontWeight: FontWeight.w500,
                            color: c.ok,
                          ),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 6),
                ],
                Text(title, style: titleStyle),
                const SizedBox(height: 6),
                ...switch (_step) {
                  _Step.email => _phoneEmail(context, action),
                  _Step.found => _phoneFound(context),
                  _Step.manual => _phoneManual(context),
                  _Step.provider => _providerStep(context),
                  _Step.oauth => _oauthStep(context),
                },
                if (_error != null) ...[
                  const SizedBox(height: 16),
                  Column(
                    key: _errorKey,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      AccountErrorView(
                        error: _error!,
                        certificate: _certificate,
                        onTrust: _busy ? null : _trustAndRetry,
                      ),
                      _reportLink(context),
                    ],
                  ),
                ],
              ],
            ),
          ),
        ),
        if (_step == _Step.email)
          Center(
            child: ListenableBuilder(
              listenable: _email,
              builder: (context, _) => PiumaButton(
                label: l.setUpManually,
                kind: PiumaButtonKind.tertiary,
                size: PiumaButtonSize.touch,
                onPressed: _emailReady && !_busy ? _manual : null,
              ),
            ),
          )
        else
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 12, 24, 0),
            child: action,
          ),
        if (_step == _Step.oauth && _busy)
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 8, 24, 0),
            child: PiumaButton(
              label: l.cancel,
              kind: PiumaButtonKind.tertiary,
              size: PiumaButtonSize.large,
              onPressed: widget.source.cancelOAuth,
            ),
          ),
        const SizedBox(height: 16),
      ],
    );
  }

  List<Widget> _phoneEmail(BuildContext context, Widget action) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return [
      Text(
        l.findSettingsHint,
        style: TextStyle(fontSize: PiumaFontSize.body, color: c.muted),
      ),
      const SizedBox(height: 24),
      PiumaTextField(
        label: l.emailAddress,
        controller: _email,
        autofocus: true,
        keyboardType: TextInputType.emailAddress,
        autofillHints: const [AutofillHints.email],
        onSubmitted: (_) => _submit(),
      ),
      const SizedBox(height: 12),
      action,
      ..._startFromGrid(context, phone: true),
    ];
  }

  List<Widget> _phoneFound(BuildContext context) {
    const gap = SizedBox(height: 16);
    return [
      const SizedBox(height: 12),
      _ServerSummary(found: _found!, onEdit: _manual),
      const SizedBox(height: 20),
      _passwordField(context, autofocus: true),
      gap,
      _accountNameField(context),
      gap,
      _senderField(context),
      const SizedBox(height: 12),
      _ColorPicker(
        value: _color,
        phone: true,
        onChanged: (col) => setState(() => _color = col),
      ),
    ];
  }

  List<Widget> _phoneManual(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    const gap = SizedBox(height: 16);
    Widget server(
      String kind,
      String role,
      TextEditingController host,
      TextEditingController port,
      ServerSecurity security,
      ValueChanged<ServerSecurity> onSecurity,
    ) => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(4, 18, 4, 8),
          child: Text.rich(
            TextSpan(
              children: [
                TextSpan(
                  text: '$kind  ',
                  style: TextStyle(
                    fontSize: PiumaFontSize.label,
                    fontWeight: FontWeight.w600,
                    letterSpacing: 0.48,
                    color: c.fg,
                  ),
                ),
                TextSpan(
                  text: role,
                  style: TextStyle(
                    fontSize: PiumaFontSize.small,
                    color: c.muted,
                  ),
                ),
              ],
            ),
          ),
        ),
        _PhoneCard(
          rows: [
            _PhoneField(
              label: l.serverHost,
              controller: host,
              mono: true,
              onSubmitted: (_) => _submit(),
            ),
            _PhoneField(
              label: l.port,
              controller: port,
              mono: true,
              keyboardType: TextInputType.number,
              onSubmitted: (_) => _submit(),
            ),
            _PhoneRow(
              label: l.security,
              child: SecurityPicker(
                value: security,
                onChanged: onSecurity,
                phone: true,
              ),
            ),
          ],
        ),
      ],
    );
    final head = [
      Text(
        _notFound ? l.settingsNotFound : _email.text.trim(),
        style: TextStyle(fontSize: PiumaFontSize.medium, color: c.muted),
      ),
      const SizedBox(height: 18),
      ProtocolPicker(jmap: _jmap, onChanged: _pickProtocol, phone: true),
    ];
    final names = [
      const SizedBox(height: 20),
      _accountNameField(context),
      gap,
      _senderField(context),
      const SizedBox(height: 12),
      _ColorPicker(
        value: _color,
        phone: true,
        onChanged: (col) => setState(() => _color = col),
      ),
    ];
    Widget note(String text) => Padding(
      padding: const EdgeInsets.fromLTRB(4, 6, 4, 0),
      child: Text(
        text,
        style: TextStyle(fontSize: PiumaFontSize.label, color: c.muted),
      ),
    );
    if (_jmap) {
      return [
        ...head,
        const SizedBox(height: 18),
        _PhoneCard(
          rows: [
            _PhoneField(
              label: l.serverHost,
              controller: _jmapServer,
              mono: true,
              onSubmitted: (_) => _submit(),
            ),
            _PhoneField(
              label: l.password,
              controller: _password,
              obscure: true,
              onSubmitted: (_) => _submit(),
            ),
          ],
        ),
        note(l.jmapSignsIn),
        ...names,
      ];
    }
    return [
      ...head,
      server(
        'IMAP',
        l.incoming,
        _imapHost,
        _imapPort,
        _imapSecurity,
        (s) => setState(() {
          _imapSecurity = s;
          _imapPort.text = s == ServerSecurity.tls ? '993' : '143';
        }),
      ),
      server(
        'SMTP',
        l.outgoing,
        _smtpHost,
        _smtpPort,
        _smtpSecurity,
        (s) => setState(() {
          _smtpSecurity = s;
          _smtpPort.text = s == ServerSecurity.tls ? '465' : '587';
        }),
      ),
      _portWarning(context),
      const SizedBox(height: 18),
      _PhoneCard(
        rows: [
          _PhoneField(
            label: l.username,
            controller: _username,
            onSubmitted: (_) => _submit(),
          ),
          _PhoneField(
            label: l.password,
            controller: _password,
            obscure: true,
            onSubmitted: (_) => _submit(),
          ),
        ],
      ),
      note(l.usedForBoth),
      ...names,
    ];
  }

  /// Under an error: the report sheet, with Problem picked and a title.
  /// What was typed stays out of it; the log hides addresses and servers.
  Widget _reportLink(BuildContext context) {
    final l = AppLocalizations.of(context);
    return PiumaEnter(
      child: Align(
        alignment: AlignmentDirectional.centerStart,
        child: SizedBox(
          height: 44,
          child: Align(
            alignment: AlignmentDirectional.centerStart,
            child: _TextLink(
              label: l.reportThisProblem,
              onTap: () => openReport(
                context,
                source: widget.source,
                title: l.reportCantAddAccount,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// A grouped card of the phone's manual form: one setting per row.
/// "Account connected": the check, the title, and a card with the account
/// and how its first download goes (`OnboardingDone`).
class _Connected extends StatelessWidget {
  const _Connected({required this.source, required this.account});

  final MailSource source;
  final MailAccount account;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final number = NumberFormat.decimalPattern(
      Localizations.localeOf(context).toLanguageTag(),
    );
    final name = account.name.trim();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Container(
          width: 48,
          height: 48,
          decoration: BoxDecoration(color: c.soft, shape: BoxShape.circle),
          child: Center(
            child: PiumaIconView(
              PiumaIcon.check,
              size: 24,
              color: c.accentText,
            ),
          ),
        ),
        const SizedBox(height: 22),
        Text(
          l.accountConnected,
          style: TextStyle(
            fontSize: 30,
            height: 1.1,
            fontWeight: FontWeight.w600,
            letterSpacing: -0.9,
            color: c.fg,
          ),
        ),
        const SizedBox(height: 6),
        Text(
          l.accountConnectedLead,
          style: TextStyle(
            fontSize: PiumaFontSize.body,
            height: 1.4,
            color: c.muted,
          ),
        ),
        const SizedBox(height: 22),
        Container(
          padding: const EdgeInsets.all(PiumaSpace.s16),
          decoration: BoxDecoration(
            border: Border.all(color: c.line),
            borderRadius: BorderRadius.circular(PiumaRadius.card + 2),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Container(
                    width: 36,
                    height: 36,
                    decoration: BoxDecoration(
                      color: account.color,
                      shape: BoxShape.circle,
                    ),
                    child: Center(
                      child: ExcludeSemantics(
                        child: Text(
                          name.isEmpty ? '' : name.characters.first,
                          style: TextStyle(
                            fontSize: PiumaFontSize.medium,
                            fontWeight: FontWeight.w600,
                            // White on the account's color in both themes.
                            color: PiumaColors.light.onAccent,
                          ),
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(width: PiumaSpace.s12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Row(
                          children: [
                            Flexible(
                              child: Text(
                                name,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  fontSize: PiumaFontSize.body,
                                  fontWeight: FontWeight.w600,
                                  color: c.fg,
                                ),
                              ),
                            ),
                            const SizedBox(width: 7),
                            Container(
                              width: 8,
                              height: 8,
                              decoration: BoxDecoration(
                                color: account.color,
                                shape: BoxShape.circle,
                              ),
                            ),
                          ],
                        ),
                        Text(
                          account.email,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: PiumaFontSize.medium,
                            color: c.muted,
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 14),
              ValueListenableBuilder<SyncStatus>(
                valueListenable: source.status,
                builder: (context, s, _) {
                  final mine = s.downloading == account.id && s.total > 0;
                  final waiting = s.phase == SyncPhase.downloading && !mine;
                  final part = mine ? (s.done / s.total).clamp(0.0, 1.0) : 1.0;
                  return Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      PiumaProgress(
                        // Waiting for another account: not known yet.
                        value: waiting ? null : part,
                        color: account.color,
                        track: c.chip,
                      ),
                      const SizedBox(height: 8),
                      Row(
                        crossAxisAlignment: CrossAxisAlignment.baseline,
                        textBaseline: TextBaseline.alphabetic,
                        children: [
                          Expanded(
                            child: Text(
                              mine || waiting
                                  ? l.connectedDownloading
                                  : l.connectedUpToDate,
                              style: TextStyle(
                                fontSize: PiumaFontSize.small,
                                color: c.muted,
                              ),
                            ),
                          ),
                          if (mine)
                            Text(
                              '${number.format(s.done)} / '
                              '${number.format(s.total)}',
                              style: TextStyle(
                                fontFamily: PiumaFonts.mono,
                                fontSize: PiumaFontSize.label,
                                color: c.muted,
                              ),
                            ),
                        ],
                      ),
                    ],
                  );
                },
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _PhoneCard extends StatelessWidget {
  const _PhoneCard({required this.rows});
  final List<Widget> rows;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        border: Border.all(color: c.line),
        borderRadius: BorderRadius.circular(PiumaRadius.card),
      ),
      child: Column(
        children: [
          for (final (i, row) in rows.indexed)
            DecoratedBox(
              decoration: BoxDecoration(
                border: i == rows.length - 1
                    ? null
                    : Border(bottom: BorderSide(color: c.line)),
              ),
              child: row,
            ),
        ],
      ),
    );
  }
}

/// A label on the left and its control on the right.
class _PhoneRow extends StatelessWidget {
  const _PhoneRow({required this.label, required this.child});
  final String label;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return ConstrainedBox(
      constraints: const BoxConstraints(minHeight: 46),
      child: Padding(
        padding: const EdgeInsetsDirectional.fromSTEB(14, 0, 6, 0),
        child: Row(
          children: [
            SizedBox(
              width: 88,
              child: ExcludeSemantics(
                child: Text(
                  label,
                  style: TextStyle(
                    fontSize: PiumaFontSize.medium,
                    color: c.muted,
                  ),
                ),
              ),
            ),
            Expanded(child: child),
          ],
        ),
      ),
    );
  }
}

/// A borderless field inside a [_PhoneCard].
class _PhoneField extends StatelessWidget {
  const _PhoneField({
    required this.label,
    required this.controller,
    this.mono = false,
    this.obscure = false,
    this.keyboardType,
    this.onSubmitted,
  });

  final String label;
  final TextEditingController controller;
  final bool mono;
  final bool obscure;
  final TextInputType? keyboardType;
  final ValueChanged<String>? onSubmitted;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return _PhoneRow(
      label: label,
      child: Semantics(
        label: label,
        textField: true,
        child: TextField(
          controller: controller,
          obscureText: obscure,
          keyboardType: keyboardType,
          onSubmitted: onSubmitted,
          cursorColor: c.accent,
          style: TextStyle(
            fontFamily: mono ? PiumaFonts.mono : PiumaFonts.sans,
            fontSize: mono ? 14 : 15,
            color: c.fg,
          ),
          decoration: const InputDecoration.collapsed(hintText: ''),
        ),
      ),
    );
  }
}

/// The found servers, as in the mockup: kind, host, role · port · TLS. A
/// JMAP account has one row for both directions.
class _ServerSummary extends StatelessWidget {
  const _ServerSummary({required this.found, this.onEdit});
  final FoundSettings found;

  /// On the phone: host over "role · port · TLS", and Edit on the last row.
  final VoidCallback? onEdit;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    // "Incoming · 993 · SSL", the port in mono.
    List<InlineSpan> detail(String role, MailServer s) => [
      TextSpan(text: '$role · '),
      TextSpan(
        text: '${s.port}',
        style: TextStyle(fontFamily: PiumaFonts.mono),
      ),
      TextSpan(
        text:
            ' · ${switch (s.security) {
              ServerSecurity.tls => 'SSL',
              ServerSecurity.startTls => 'STARTTLS',
              ServerSecurity.none => '—',
            }}',
      ),
    ];
    Widget row(
      String kind,
      String host,
      List<InlineSpan> detail, {
      bool last = false,
    }) {
      if (onEdit != null) {
        return Container(
          padding: const EdgeInsetsDirectional.fromSTEB(14, 12, 6, 12),
          decoration: BoxDecoration(
            border: last ? null : Border(bottom: BorderSide(color: c.line)),
          ),
          child: Row(
            children: [
              SizedBox(
                width: 54,
                child: Text(
                  kind,
                  style: TextStyle(
                    fontSize: PiumaFontSize.label,
                    fontWeight: FontWeight.w600,
                    letterSpacing: 0.48,
                    color: c.muted,
                  ),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      host,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontFamily: PiumaFonts.mono,
                        fontSize: PiumaFontSize.medium,
                        color: c.fg,
                      ),
                    ),
                    Text.rich(
                      TextSpan(children: detail),
                      style: TextStyle(
                        fontSize: PiumaFontSize.label,
                        color: c.muted,
                      ),
                    ),
                  ],
                ),
              ),
              if (last)
                PiumaButton(
                  label: l.editServers,
                  kind: PiumaButtonKind.tertiary,
                  size: PiumaButtonSize.compact,
                  onPressed: onEdit,
                )
              else
                const SizedBox(width: 8),
            ],
          ),
        );
      }
      return Container(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
        decoration: BoxDecoration(
          border: last ? null : Border(bottom: BorderSide(color: c.line)),
        ),
        child: Row(
          children: [
            SizedBox(
              width: 48,
              child: Text(
                kind,
                style: TextStyle(
                  fontSize: PiumaFontSize.label,
                  fontWeight: FontWeight.w600,
                  letterSpacing: 0.48,
                  color: c.muted,
                ),
              ),
            ),
            const SizedBox(width: 16),
            Expanded(
              child: Text(
                host,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontFamily: PiumaFonts.mono,
                  fontSize: PiumaFontSize.medium,
                  color: c.fg,
                ),
              ),
            ),
            Text.rich(
              TextSpan(children: detail),
              style: TextStyle(fontSize: PiumaFontSize.small, color: c.muted),
            ),
          ],
        ),
      );
    }

    return Container(
      decoration: BoxDecoration(
        border: Border.all(color: c.line),
        borderRadius: BorderRadius.circular(PiumaRadius.card),
      ),
      child: Column(
        children: [
          if (found.jmapHost case final host?)
            row('JMAP', host, [
              TextSpan(text: '${l.incomingAndOutgoing} · HTTPS'),
            ], last: true)
          else ...[
            row('IMAP', found.imap.host, detail(l.incoming, found.imap)),
            row(
              'SMTP',
              found.smtp.host,
              detail(l.outgoing, found.smtp),
              last: true,
            ),
          ],
        ],
      ),
    );
  }
}

class _TextLink extends StatelessWidget {
  const _TextLink({required this.label, required this.onTap});
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Text(
        label,
        style: TextStyle(
          fontSize: PiumaFontSize.small,
          fontWeight: FontWeight.w500,
          color: c.accentText,
        ),
      ),
    );
  }
}

/// SSL/TLS or STARTTLS, as a segmented control; also in an account's
/// servers.
class SecurityPicker extends StatelessWidget {
  const SecurityPicker({
    super.key,
    required this.value,
    required this.onChanged,
    this.phone = false,
  });
  final ServerSecurity value;
  final ValueChanged<ServerSecurity> onChanged;

  /// Inside a phone card row: no label, the options share the width.
  final bool phone;

  @override
  Widget build(BuildContext context) => _Segments(
    label: phone ? null : AppLocalizations.of(context).security,
    value: value,
    options: const {
      ServerSecurity.tls: 'SSL/TLS',
      ServerSecurity.startTls: 'STARTTLS',
    },
    onChanged: onChanged,
    phone: phone,
  );
}

/// The manual form's choice: IMAP and SMTP, or one JMAP server.
class ProtocolPicker extends StatelessWidget {
  const ProtocolPicker({
    super.key,
    required this.jmap,
    required this.onChanged,
    this.phone = false,
  });
  final bool jmap;
  final ValueChanged<bool> onChanged;

  /// Full width, as the phone's cards are.
  final bool phone;

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return _Segments(
      label: l.serverType,
      value: jmap,
      options: {false: l.imapAndSmtp, true: 'JMAP'},
      onChanged: onChanged,
      phone: phone,
    );
  }
}

/// A row of options on a soft track; the one picked is raised.
class _Segments<T> extends StatelessWidget {
  const _Segments({
    required this.label,
    required this.value,
    required this.options,
    required this.onChanged,
    required this.phone,
  });
  final String? label;
  final T value;
  final Map<T, String> options;
  final ValueChanged<T> onChanged;
  final bool phone;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    Widget option(T v, String label) {
      final on = value == v;
      return Semantics(
        selected: on,
        child: PiumaPressable(
          onTap: () => onChanged(v),
          semanticLabel: label,
          target: PiumaTouch.target,
          child: AnimatedContainer(
            duration: PiumaMotion.press,
            curve: PiumaMotion.curve,
            height: phone ? 32 : 36,
            padding: const EdgeInsets.symmetric(horizontal: 12),
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: on ? c.surface : null,
              borderRadius: BorderRadius.circular(7),
              boxShadow: on
                  ? const [
                      BoxShadow(
                        color: Color(0x14000000),
                        blurRadius: 2,
                        offset: Offset(0, 1),
                      ),
                    ]
                  : const [],
            ),
            child: Text(
              label,
              style: TextStyle(
                fontSize: PiumaFontSize.small,
                fontWeight: on ? FontWeight.w600 : FontWeight.w400,
                color: on ? c.fg : c.muted,
              ),
            ),
          ),
        ),
      );
    }

    // The track is drawn 38 tall on the phone and 44 on the desktop, in
    // the middle of touch targets a little taller.
    final height = phone ? 38.0 : 44.0;
    final room = (PiumaTouch.target - height) / 2;
    final track = Stack(
      children: [
        Positioned.fill(
          top: room,
          bottom: room,
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: phone ? c.chip : c.bg,
              borderRadius: BorderRadius.circular(PiumaRadius.button),
            ),
          ),
        ),
        Padding(
          padding: EdgeInsets.symmetric(horizontal: phone ? 3 : 4),
          child: Row(
            mainAxisSize: phone ? MainAxisSize.max : MainAxisSize.min,
            children: [
              for (final MapEntry(:key, :value) in options.entries)
                if (phone)
                  Expanded(child: option(key, value))
                else
                  option(key, value),
            ],
          ),
        ),
      ],
    );
    if (label == null) return track;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          label!,
          style: TextStyle(
            fontSize: PiumaFontSize.small,
            fontWeight: FontWeight.w500,
            color: c.muted,
          ),
        ),
        SizedBox(height: 6 - room),
        track,
      ],
    );
  }
}

/// Where a JMAP session lives: a full URL as typed, or the server's
/// well-known address.
String jmapSessionUrl(String server) {
  final s = server.trim();
  if (s.startsWith('https://') || s.startsWith('http://')) return s;
  return 'https://$s/.well-known/jmap';
}

class _ColorPicker extends StatelessWidget {
  const _ColorPicker({
    required this.value,
    required this.onChanged,
    this.phone = false,
  });
  final Color value;
  final ValueChanged<Color> onChanged;

  /// The label above and larger dots, each a finger-sized target.
  final bool phone;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final label = Text(
      l.color,
      style: TextStyle(
        fontSize: PiumaFontSize.small,
        fontWeight: FontWeight.w500,
        color: c.muted,
      ),
    );
    final dot = phone ? 24.0 : 20.0;
    List<Widget> dotsIn(double target) => [
      for (final col in PiumaAccountColors.all)
        Semantics(
          selected: col == value,
          child: PiumaPressable(
            onTap: () => onChanged(col),
            child: SizedBox.square(
              dimension: target,
              child: Center(
                child: AnimatedContainer(
                  duration: PiumaMotion.press,
                  curve: PiumaMotion.curve,
                  width: dot,
                  height: dot,
                  decoration: BoxDecoration(
                    color: col,
                    shape: BoxShape.circle,
                    boxShadow: col == value
                        ? [
                            // Painted in order: outer ring, then gap.
                            BoxShadow(color: col, spreadRadius: 4),
                            BoxShadow(color: c.surface, spreadRadius: 2),
                          ]
                        : const [],
                  ),
                ),
              ),
            ),
          ),
        ),
    ];
    return Semantics(
      label: l.accountColor,
      child: phone
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                label,
                const SizedBox(height: 4),
                // Eight dots share a narrow phone: their targets shrink to
                // fit, down from 44.
                LayoutBuilder(
                  builder: (context, box) => Transform.translate(
                    offset: towardStart(context, 10),
                    child: Row(
                      children: dotsIn(
                        min(44, box.maxWidth / PiumaAccountColors.all.length),
                      ),
                    ),
                  ),
                ),
              ],
            )
          : Row(
              children: [
                SizedBox(width: 56, child: label),
                ...dotsIn(32),
              ],
            ),
    );
  }
}

class _AccountsPanel extends StatelessWidget {
  const _AccountsPanel({
    required this.accounts,
    required this.below,
    required this.side,
  });
  final List<MailAccount> accounts;

  /// Under the form, in a narrow window, instead of beside it: only as
  /// tall as what it says.
  final bool below;

  /// The room at the form's sides, to line up with it when [below].
  final double side;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Container(
      padding: below
          ? EdgeInsets.symmetric(horizontal: side, vertical: 24)
          : const EdgeInsets.fromLTRB(32, 40, 32, 36),
      decoration: BoxDecoration(
        color: c.bg,
        border: below
            ? Border(top: BorderSide(color: c.line))
            : BorderDirectional(start: BorderSide(color: c.line)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l.yourAccounts.toUpperCase(),
            style: PiumaType.label.copyWith(
              color: c.muted,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 14),
          if (accounts.isEmpty)
            Text(
              l.noAccountsYet,
              style: TextStyle(
                fontSize: PiumaFontSize.medium,
                height: 1.5,
                color: c.muted,
              ),
            ),
          for (final a in accounts)
            Container(
              padding: const EdgeInsets.symmetric(vertical: 12),
              decoration: BoxDecoration(
                border: Border(bottom: BorderSide(color: c.line)),
              ),
              child: Row(
                children: [
                  Container(
                    width: 32,
                    height: 32,
                    decoration: BoxDecoration(
                      color: a.color,
                      shape: BoxShape.circle,
                    ),
                    alignment: Alignment.center,
                    child: Text(
                      a.name.characters.first.toUpperCase(),
                      style: TextStyle(
                        fontSize: PiumaFontSize.small,
                        fontWeight: FontWeight.w600,
                        color: inkOn(a.color),
                      ),
                    ),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          a.name,
                          style: TextStyle(
                            fontSize: PiumaFontSize.body,
                            fontWeight: FontWeight.w500,
                            color: c.fg,
                          ),
                        ),
                        Text(
                          a.email,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: PiumaFontSize.small,
                            color: c.muted,
                          ),
                        ),
                      ],
                    ),
                  ),
                  PiumaIconView(PiumaIcon.check, size: 13, color: c.ok),
                  const SizedBox(width: 5),
                  Text(
                    l.connected,
                    style: TextStyle(
                      fontSize: PiumaFontSize.label,
                      color: c.ok,
                    ),
                  ),
                ],
              ),
            ),
          if (!below) const Spacer(),
          SizedBox(height: below && accounts.isEmpty ? 14 : 24),
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Padding(
                padding: const EdgeInsets.only(top: 2),
                child: PiumaIconView(PiumaIcon.lock, size: 15, color: c.muted),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  l.privacyNote,
                  style: TextStyle(
                    fontSize: PiumaFontSize.small,
                    height: 1.5,
                    color: c.muted,
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
