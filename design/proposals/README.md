# Design proposals

These proposals are **Mockup only** and must be approved by Matteo before app UI changes. They do not supersede the approved canvas or change the app's current screen status. Once approved, the boards move to the canvas and the screen map (`~/wiki/projects/piuma-mail/design/MOCKUP.md`).

| Screen | Proposal | App files (unchanged) | Status |
| --- | --- | --- | --- |
| Address book with CardDAV: Contacts card in account details, its states, contacts in recipient suggestions; alternative Settings › Contacts | [Address book](carddav-address-book.html), boards `ContactsAccountToApprove`, `ContactsStatesToApprove`, `ComposeSuggest` (changed), `ContactsSettingsAlternative` | `app/lib/settings/account_page.dart`, `app/lib/compose/compose_pane.dart`, `core/src/store.rs` (`suggest_recipients`) | Mockup only · pending Matteo approval |

Each HTML file is self-contained, with the generated `design/tokens.css` embedded verbatim. It makes no network requests. Open it directly in a browser; the button at the top switches light and dark. `?board=A1&theme=dark` shows one board. Fonts fall back to system fonts if Geist is not installed.
