/// An account's contacts (`ContactsAccountToApprove`): the address book
/// on its own server, read to suggest recipients. Piuma only reads it.
library;

/// Where an account's contacts stand, as its Contacts card shows them
/// (`ContactsStatesToApprove`).
enum ContactsState {
  /// Never looked for yet: the card looks when it is first shown.
  unknown,

  /// Looking for an address book (state 1).
  looking,

  /// No address book found: its address can be typed (state 3).
  notFound,

  /// Turned off: nothing is kept on this device.
  off,

  /// On, with the count and when it last synced.
  on,

  /// Reading the server now (state 2).
  syncing,

  /// The last read failed; the contacts already here stay (state 4).
  failed,

  /// Signs in with a provider's page without contacts. The card isn't
  /// shown.
  unavailable,

  /// Google, for an account added before contacts, or Microsoft, until
  /// the person allows it: its OK is needed, once, in the browser
  /// (state 5).
  needsConsent,

  /// Google or Microsoft, contacts not granted on its page (state 6).
  consentDeclined,
}

/// How the address book signs in.
enum ContactsVia {
  /// Found on its own with the account's sign-in.
  account,

  /// An address typed by hand, with the account's sign-in.
  address,

  /// An address typed by hand, with a sign-in of its own.
  otherSignIn,

  /// The provider's own server, with the account's sign-in on its page
  /// ([ContactsStatus.provider]: "CardDAV · Google").
  provider,
}

/// Why the last read failed.
enum ContactsProblem {
  signIn,

  /// An address book on a server the sign-in isn't trusted with was left
  /// out, never read.
  untrusted,
  unreachable,
  other,
}

class ContactsStatus {
  const ContactsStatus({
    this.state = ContactsState.unknown,
    this.count = 0,
    this.syncedAt,
    this.done = 0,
    this.total = 0,
    this.server = '',
    this.domain = '',
    this.via = ContactsVia.account,
    this.username = '',
    this.problem,
    this.provider = '',
    this.graph = false,
  });

  static const unavailable = ContactsStatus(state: ContactsState.unavailable);

  final ContactsState state;

  /// Contacts kept on this device.
  final int count;
  final DateTime? syncedAt;

  /// While [ContactsState.syncing]: contacts read so far, of [total] (0
  /// while counting).
  final int done;
  final int total;

  /// The server's host, as "dav.example.com".
  final String server;

  /// The account's email domain.
  final String domain;
  final ContactsVia via;

  /// With [ContactsVia.otherSignIn]: its user name.
  final String username;
  final ContactsProblem? problem;

  /// The provider whose page the account signs in with, when it reads its
  /// contacts that way ("Google"); empty otherwise.
  final String provider;

  /// Read from Microsoft Graph rather than CardDAV ("Graph · Microsoft").
  final bool graph;

  /// The switch is on: contacts are (being) kept.
  bool get isOn =>
      state == ContactsState.on ||
      state == ContactsState.syncing ||
      state == ContactsState.failed;

  /// Something is happening that the card follows.
  bool get busy =>
      state == ContactsState.looking || state == ContactsState.syncing;

  ContactsStatus copyWith({ContactsState? state}) => ContactsStatus(
    state: state ?? this.state,
    count: count,
    syncedAt: syncedAt,
    done: done,
    total: total,
    server: server,
    domain: domain,
    via: via,
    username: username,
    problem: problem,
    provider: provider,
    graph: graph,
  );
}
