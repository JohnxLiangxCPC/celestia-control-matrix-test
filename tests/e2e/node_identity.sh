#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
bash deploy/cluster/run.sh config
cd target/cluster/identity
for node in {llm,mcp,agent}-{1,2}; do
    openssl verify -CAfile ca.pem -purpose sslclient "$node/cert.pem"
    if openssl verify -CAfile ca.pem -purpose sslserver "$node/cert.pem" 2>/dev/null; then
        echo 'Unexpected server usage' >&2
        exit 1
    fi
    fingerprint=$(openssl x509 -in "$node/cert.pem" -outform DER | sha256sum | cut -d' ' -f1)
    grep -Fqx "$fingerprint $node" roster
    test ! -e "$node/roster"
done
test "$(wc -l < roster)" == 6
for node in control-{1,2}; do
    cmp "$node/roster" roster
    openssl verify -CAfile ca.pem -purpose sslserver -verify_hostname "$node" "$node/cert.pem"
    if openssl verify -CAfile ca.pem -purpose sslclient "$node/cert.pem" 2>/dev/null; then
        echo 'Unexpected client usage' >&2
        exit 1
    fi
done
if openssl verify -CAfile ca.pem -verify_hostname control-2 control-1/cert.pem 2>/dev/null; then
    exit 1
fi
