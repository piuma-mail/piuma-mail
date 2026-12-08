---
id: signin.wrong-password
title: The server didn't accept the password
summary: Typos, the user name, app passwords, and IMAP turned off at the provider
section: accounts
keywords: [wrong password, password refused, did not accept, sign in, user name, username, login, authentication failed, imap]
platforms: [all]
related: [signin.app-password, signin.oauth]
---

When you add an account, Piuma signs in to your provider's mail server with the address and password you typed. If the server says no, it's almost always one of the reasons below. Your password goes only to your provider's mail server.

## Check what you typed {#typos}

- Look for a space at the start or the end, especially if you pasted the password.
- Check Caps Lock, and the keyboard language if your password has symbols or accents.
- Sign in on your provider's website with the same password. If it fails there too, reset it there first.

## Your provider wants an app password {#app-password}

Gmail, iCloud, Yahoo and many others don't let mail apps use your usual password once two-step verification is on. You make a second password just for Piuma, and use it here instead.

[Create an app password](help:signin.app-password)

Google and Microsoft accounts can also sign in through their own page in your browser, with no password typed in Piuma: see [Sign in with Google or Microsoft](help:signin.oauth).

## The user name isn't your address {#user-name}

Most servers use your full address, such as `anna@example.com`, as the user name. Some use only the part before the @, or a separate account name your provider gave you. If your provider's help pages say so, open the server settings and change **Username**.

## IMAP is turned off {#imap-off}

Some providers turn off access from mail apps until you allow it. Look in your provider's web settings for **IMAP**, **POP and IMAP** or **Mail apps**, turn it on, wait a few minutes and try again.

> If it still doesn't work, your provider can tell you which user name and password its mail server expects.
