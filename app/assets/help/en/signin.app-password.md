---
id: signin.app-password
title: Create an app password
summary: Gmail, iCloud, Yahoo and others that ask for one, and Fastmail's API token
section: accounts
keywords: [app password, app-specific password, api token, token, 2-step verification, two-factor, gmail, google, icloud, apple, yahoo, fastmail]
platforms: [all]
related: [signin.wrong-password, signin.oauth]
---

Some providers don't let mail apps use your usual password. Instead you create a second password just for Piuma, in your account's security settings. It works only for mail, you can remove it at any time without changing your usual password, and your usual password keeps working everywhere else.

## Create one {#create}

:::tabs
::tab[Gmail]{provider=gmail}
1. Turn on 2-Step Verification in your Google Account.
2. Open App passwords and create one named “Piuma”.
3. Paste the 16 letters in Piuma, where it asks for the password.

[Open App passwords](https://myaccount.google.com/apppasswords){.button}
::tab[iCloud]{provider=icloud}
1. Turn on two-factor authentication for your Apple Account.
2. In Sign-In and Security, open App-Specific Passwords and create one named “Piuma”.
3. Paste it in Piuma, where it asks for the password.

[Open Apple Account](https://account.apple.com/account/manage){.button}
::tab[Yahoo]{provider=yahoo}
1. Sign in to your Yahoo account and open Account Security.
2. Choose Generate app password and name it “Piuma”.
3. Paste it in Piuma, where it asks for the password.
::tab[Fastmail]{provider=fastmail}
1. In Settings, open Privacy & Security, then Manage API tokens.
2. Create a token named “Piuma” with access to Email and Email submission.
3. Paste it in Piuma, where it asks for the API token.

[Open API tokens](https://app.fastmail.com/settings/security/tokens){.button}
:::

## Another provider {#other}

Look in your account's security settings for **App passwords**, **App-specific passwords** or **Passwords for mail apps**. If there is nothing like it, your usual password may be the right one: see [The server didn't accept the password](help:signin.wrong-password).

## Good to know {#good-to-know}

- Copy it exactly as your provider shows it, and paste it rather than typing it if you can.
- If you change your usual password, some providers remove your app passwords. Piuma then asks you to sign in again: create a new one and paste it.
- Use one app password per app or device, so you can remove one without affecting the others.

> Google and Microsoft accounts can sign in through their own page instead: see [Sign in with Google or Microsoft](help:signin.oauth).
