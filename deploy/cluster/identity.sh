#!/usr/bin/env bash
# Offline CA for one isolated Compose project. Never copy the CA key into a service.
set -euo pipefail
umask 077
root=${1:?expected new credentials directory}
mkdir -m 700 "$root"
cd "$root"
openssl req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout ca.key -out ca.pem -days 7 -subj /CN=Celestia-Local-CA \
  -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign
for name in {control,llm,mcp,agent}-{1,2}; do
    mkdir "$name"
    openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
      -keyout "$name/key.pem" -out "$name.csr" -subj "/CN=$name"
    usage=clientAuth
    if [[ "$name" == control-* ]]; then usage=serverAuth; fi
    printf 'subjectAltName=DNS:%s\nextendedKeyUsage=%s\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n' "$name" "$usage" >"$name.ext"
    openssl x509 -req -days 3 -in "$name.csr" -CA ca.pem -CAkey ca.key \
      -CAcreateserial -out "$name/cert.pem" -extfile "$name.ext"
    cp ca.pem "$name/"
    if [[ "$usage" == clientAuth ]]; then
        fingerprint=$(openssl x509 -in "$name/cert.pem" -outform DER | sha256sum | cut -d' ' -f1)
        echo "$fingerprint $name" >> roster
    fi
done
for name in control-{1,2}; do cp roster "$name/"; done
# Each container sees only its own read-only bind mount below a 0700 parent.
for name in {control,llm,mcp,agent}-{1,2}; do
    chmod 755 "$name"
    chmod 444 "$name"/*
done
