#!/bin/sh
# Starts a throwaway Dovecot POP3 server for the engine's integration tests.
#
#   tools/test-pop3-server.sh            # POP3 over TLS on 127.0.0.1:31995
#   PIUMA_TEST_POP3=127.0.0.1:31995 cargo test -p piuma-core --test pop3_server
#
# Ports: 31995 POP3 with TLS from the first byte, 31110 POP3 with STLS, and
# 31144 IMAP without TLS, which the tests use to put mail in (APPEND).
# The certificate is self-signed, made at start for 127.0.0.1: the tests
# trust it the way a person would, by its fingerprint.
# Users: any name with password "test" (e.g. alice / test). Signing in
# offers SCRAM-SHA-256, PLAIN and LOGIN, and USER/PASS. Mail and the
# certificate live in a temporary folder that is deleted when the server
# stops (Ctrl+C).
# Needs Dovecot 2.3 or 2.4 with POP3 (apt install dovecot-imapd
# dovecot-pop3d) and openssl, or Docker:
#   docker run --rm --network host -v "$PWD/tools:/tools:ro" --entrypoint sh \
#     dovecot/dovecot:2.3.21.1 /tools/test-pop3-server.sh
# (host network: it listens on 127.0.0.1 only).
set -eu
POP3S_PORT="${POP3S_PORT:-31995}"
POP3_PORT="${POP3_PORT:-31110}"
IMAP_PORT="${IMAP_PORT:-31144}"
DIR="$(mktemp -d)"
trap 'kill "$(cat "$DIR/run/master.pid" 2>/dev/null)" 2>/dev/null; rm -rf "$DIR"' EXIT INT TERM
mkdir -p "$DIR/run" "$DIR/mail"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -days 2 -subj "/CN=127.0.0.1/O=Piuma Test" \
  -addext "subjectAltName=IP:127.0.0.1" \
  -keyout "$DIR/key.pem" -out "$DIR/cert.pem" 2>/dev/null
# Dovecot refuses to run its workers as root: borrow its own user then.
if [ "$(id -u)" = 0 ]; then
  RUN_USER=dovecot
  chown -R dovecot "$DIR"
else
  RUN_USER="$(id -un)"
fi
RUN_UID="$(id -u "$RUN_USER")"
RUN_GID="$(id -g "$RUN_USER")"
# Dovecot 2.4 renamed most of these settings and wants its configuration
# version first; 2.3 refuses the new names. Both get the same server.
VERSION="$(dovecot --version | cut -d' ' -f1)"
case "$VERSION" in
  2.[0-3].*) NEW=no ;;
  *) NEW=yes ;;
esac
{
  if [ "$NEW" = yes ]; then
    cat <<CONF
dovecot_config_version = 2.4.0
dovecot_storage_version = 2.4.0
CONF
  fi
  cat <<CONF
protocols = imap pop3
listen = 127.0.0.1
base_dir = $DIR/run
state_dir = $DIR/run
log_path = $DIR/dovecot.log
default_login_user = $RUN_USER
default_internal_user = $RUN_USER
default_internal_group = $(id -gn "$RUN_USER")
auth_mechanisms = plain login scram-sha-256
mail_uid = $RUN_UID
mail_gid = $RUN_GID
first_valid_uid = 0
namespace inbox {
  inbox = yes
}
service pop3-login {
  inet_listener pop3 {
    port = $POP3_PORT
  }
  inet_listener pop3s {
    port = $POP3S_PORT
    ssl = yes
  }
}
service imap-login {
  inet_listener imap {
    port = $IMAP_PORT
  }
  inet_listener imaps {
    port = 0
  }
}
service anvil {
  chroot =
}
service imap-login {
  chroot =
}
service pop3-login {
  chroot =
}
CONF
  if [ "$NEW" = yes ]; then
    cat <<CONF
ssl = yes
ssl_server_cert_file = $DIR/cert.pem
ssl_server_key_file = $DIR/key.pem
auth_allow_cleartext = yes
mail_driver = maildir
mail_path = $DIR/mail/%{user}
mail_home = $DIR/mail/%{user}
passdb static {
  password = test
}
userdb static {
  fields {
    uid = $RUN_UID
    gid = $RUN_GID
    home = $DIR/mail/%{user}
  }
}
CONF
  else
    cat <<CONF
ssl = yes
ssl_cert = <$DIR/cert.pem
ssl_key = <$DIR/key.pem
disable_plaintext_auth = no
mail_location = maildir:$DIR/mail/%u
pop3_uidl_format = %08Xu%08Xv
passdb {
  driver = static
  args = password=test
}
userdb {
  driver = static
  args = uid=$RUN_UID gid=$RUN_GID home=$DIR/mail/%u
}
CONF
  fi
} > "$DIR/dovecot.conf"
echo "Dovecot $VERSION: POP3 on 127.0.0.1:$POP3S_PORT (TLS) and :$POP3_PORT (STLS), IMAP on :$IMAP_PORT (log: $DIR/dovecot.log)"
dovecot -F -c "$DIR/dovecot.conf"
