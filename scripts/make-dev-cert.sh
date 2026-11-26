#!/bin/zsh
# Create a free, local, self-signed code-signing certificate named "Kite dev" so macOS
# keeps Screen Recording / Accessibility permissions across rebuilds. No Apple account needed.
# Trusting it is optional: codesign signs fine with an untrusted self-signed cert, and macOS
# permissions key off the cert, which stays the same across rebuilds. Pass --trust to also
# mark it trusted (macOS asks for your login password once).
set -euo pipefail
NAME="Kite dev"
if security find-identity -p codesigning | grep -q "\"$NAME\""; then echo "'$NAME' already exists"; exit 0; fi
TMP=$(mktemp -d)
cat > "$TMP/cert.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CNF
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -keyout "$TMP/key.pem" -out "$TMP/cert.pem" -config "$TMP/cert.cnf" >/dev/null 2>&1
PASS=$(openssl rand -hex 12)
openssl pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" -out "$TMP/cert.p12" -passout "pass:$PASS" -legacy >/dev/null 2>&1 || \
  openssl pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" -out "$TMP/cert.p12" -passout "pass:$PASS" >/dev/null 2>&1
security import "$TMP/cert.p12" -k "$HOME/Library/Keychains/login.keychain-db" -P "$PASS" -T /usr/bin/codesign >/dev/null
if [[ "${1:-}" == "--trust" ]]; then
  security add-trusted-cert -r trustRoot -p codeSign -k "$HOME/Library/Keychains/login.keychain-db" "$TMP/cert.pem"
fi
rm -rf "$TMP"
security find-identity -p codesigning | grep "$NAME" && echo "done"
