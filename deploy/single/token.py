"""Mint a short-lived identity for the isolated Compose project only."""
import base64
import hashlib
import hmac
import json
import os
import time


def encode(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=")


def part(**claims):
    return encode(json.dumps(claims).encode())


now = int(time.time())
message = part(alg="HS256", typ="JWT") + b"." + part(
    sub="developer", iss="urn:celestia:synthetic", aud="dashboard",
    iat=now, exp=now + 900)
signature = hmac.new(os.environ["SIGNER"].encode(), message, hashlib.sha256)
print((message + b"." + encode(signature.digest())).decode())
