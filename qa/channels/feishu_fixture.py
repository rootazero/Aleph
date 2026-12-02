"""Create signed Webhook callbacks for the local Feishu protocol fixture."""

import base64
import hashlib
import json
import secrets
import subprocess
import time
from urllib.request import Request

ENCRYPT_KEY = "qa-feishu-encrypt-key-0123456789"


def signed_callback(url, event, encrypt_key=ENCRYPT_KEY):
    key = encrypt_key.encode()
    iv = secrets.token_bytes(16)
    encrypted = subprocess.run(
        ["openssl", "enc", "-aes-256-cbc", "-K", hashlib.sha256(key).hexdigest(), "-iv", iv.hex()],
        input=json.dumps(event).encode(),
        capture_output=True,
        check=True,
    ).stdout
    body = json.dumps({"encrypt": base64.b64encode(iv + encrypted).decode()}).encode()
    timestamp = str(int(time.time()))
    nonce = secrets.token_hex(12)
    signature = hashlib.sha256(timestamp.encode() + nonce.encode() + key + body).hexdigest()
    return Request(url, body, {
        "Content-Type": "application/json",
        "X-Lark-Request-Timestamp": timestamp,
        "X-Lark-Request-Nonce": nonce,
        "X-Lark-Signature": signature,
    })
