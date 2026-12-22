# Design proposals

These proposals are **Mockup only** and must be approved by Matteo before app UI changes; an approved board says so in its tag. They do not supersede the approved canvas or change the app's current screen status. Once approved, the boards move to the canvas and the screen map (`~/wiki/projects/piuma-mail/design/MOCKUP.md`).

| Screen | Proposal | App files (unchanged) | Status |
| --- | --- | --- | --- |
| Address book with CardDAV: Contacts card in account details (on by default), its states including Google and Microsoft 365, contacts in recipient suggestions and as sender pictures | [Address book](carddav-address-book.html), boards `ContactsAccountToApprove`, `ContactsStatesToApprove`, `ComposeSuggest` (changed) | `app/lib/settings/account_page.dart`, `app/lib/compose/compose_pane.dart`, `app/lib/mail/contact_photos.dart`, `core/src/store.rs` (`suggest_recipients`) | Approved by Matteo on December 6, 2026 (option A) · Mockup only until the app PR |

Each HTML file is self-contained, with the generated `design/tokens.css` embedded verbatim. It makes no network requests. Open it directly in a browser; the button at the top switches light and dark. `?board=A1&theme=dark` shows one board. Fonts fall back to system fonts if Geist is not installed.
