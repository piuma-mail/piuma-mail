---
id: signin.oauth
title: Sign in with Google or Microsoft
summary: The browser page, closing it too soon, a denied sign-in, your own client ID
section: accounts
keywords: [google, microsoft, outlook, hotmail, office 365, oauth, browser, sign in, client id, advanced, tenant, denied]
platforms: [all]
related: [signin.app-password, signin.wrong-password]
---

Google and Microsoft accounts can sign in without typing your password in Piuma. Piuma opens your provider's own page in your browser; you sign in there, and the provider gives Piuma permission to read and send your mail. Your password stays with your provider.

## How it goes {#steps}

1. In Add account, choose **Sign in with Google** or **Sign in with Microsoft**.
2. Your browser opens your provider's page. Sign in, and allow access to your mail.
3. Come back to Piuma. It goes on by itself while it says **Waiting for the browser…**

## The page was closed before it finished {#cancelled}

If you close the browser tab, or go back to Piuma before allowing access, nothing is saved. Choose the sign-in button again and finish on the provider's page.

## The provider didn't allow the sign-in {#denied}

- You chose **Cancel** or **Don't allow** on the provider's page: try again and allow access to your mail.
- A work or school account may need your organization's administrator to allow Piuma first. Ask them, or use an app password if your organization allows one: see [Create an app password](help:signin.app-password).

## Your own client ID {#client-id}

Some copies of Piuma can't sign in to a provider by themselves, and some organizations only allow apps they registered. If you have your own app registration with Google or Microsoft, open **Advanced: your own client ID** and enter its client ID; the tenant is optional, for Microsoft organizations. Leave it empty to use the client this copy of Piuma came with.

> For Google on Android, Piuma can only sign in with the client it was built with. Use an app password there, or a build made with your client.

## Settings that stay fixed {#servers}

An account that signs in this way always uses its provider's own servers, over a secure connection, so its server settings can't be changed. To use other servers, add the account with a password instead: see [The server didn't accept the password](help:signin.wrong-password).
