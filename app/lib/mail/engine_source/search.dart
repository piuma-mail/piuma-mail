part of '../engine_source.dart';

/// Search, on this device and on the servers, and saved searches.
mixin _EngineSearch on _EngineState, _EngineFiles {
  @override
  Future<SearchStart> searchStart() async {
    final s = await engine.searchStart();
    return SearchStart(
      frequent: [
        for (final f in s.frequent)
          FrequentContact(name: f.name, email: f.email, accountId: f.accountId),
      ],
      recent: s.recent,
      indexed: s.indexed,
    );
  }

  @override
  Future<void> noteSearch(String query, {bool forget = false}) =>
      engine.noteSearch(query: query, forget: forget);

  @override
  Future<void> clearSearches() => engine.clearSearches();

  @override
  Future<List<Contact>> suggestRecipients(String typed, {int limit = 6}) async {
    if (typed.trim().isEmpty || limit <= 0) return const [];
    final found = await engine.suggestRecipients(typed: typed, limit: limit);
    return recipientSuggestions(
      typed,
      [
        for (final p in found)
          Contact(
            name: p.name,
            email: p.email,
            writtenTo: p.writtenTo,
            fromContacts: p.fromContacts,
            label: p.label,
          ),
      ],
      accounts,
      {for (final account in accounts) account.id: await aliases(account.id)},
      limit: limit,
      frequent: (await searchStart()).frequent,
    );
  }

  @override
  Future<ServerResults> searchServer(String query, {int limit = 50}) async {
    final r = await srch.searchServer(query: query, limit: limit);
    return ServerResults(
      hits: [
        for (final h in r.hits)
          SearchHit(_row(h.row), snippet: h.snippet, files: h.files),
      ],
      asked: r.asked,
      failed: r.failed,
      partial: r.partial,
      partialAccounts: r.partialAccounts,
      textRefused: r.textRefused,
    );
  }

  @override
  void cancelServerSearch() => srch.cancelServerSearch();

  @override
  Future<List<SavedSearch>> savedSearches() async => [
    for (final s in await srch.savedSearches())
      SavedSearch(id: s.id, name: s.name, query: s.query),
  ];

  @override
  Future<int> saveSearch(String name, String query) async {
    final id = await srch.saveSearch(name: name, query: query);
    _changes.add(null);
    return id;
  }

  @override
  Future<bool> renameSavedSearch(int id, String name) async {
    final done = await srch.renameSavedSearch(id: id, name: name);
    if (done) _changes.add(null);
    return done;
  }

  @override
  Future<void> deleteSavedSearch(int id) async {
    await srch.deleteSavedSearch(id: id);
    _changes.add(null);
  }

  @override
  Future<SearchResults> search(String query, {int limit = 50}) async {
    final r = await engine.search(query: query, limit: limit);
    return SearchResults(
      total: r.total,
      hits: [
        for (final h in r.hits)
          SearchHit(_row(h.row), snippet: h.snippet, files: h.files),
      ],
      people: [
        for (final p in r.people)
          Contact(name: p.name, email: p.email, messages: p.messages),
      ],
      files: [for (final f in r.files) _file(f)],
      searched: r.searched,
      elapsed: Duration(milliseconds: r.millis),
    );
  }
}
