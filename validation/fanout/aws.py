"""Dependency-free AWS client: SigV4, IMDSv2 credentials, DynamoDB, S3, EC2, SSM."""

from __future__ import annotations

import hashlib
import hmac
import http.client
import json
import os
import random
import time
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import Any, Callable
from urllib.parse import parse_qsl, quote, urlsplit

IMDS = "http://169.254.169.254"
PART_SIZE = 64 * 1024 * 1024
MAX_ATTEMPTS = 5
THROTTLE_MARKERS = ("Throttling", "ProvisionedThroughputExceeded", "RequestLimitExceeded", "SlowDown")


class AwsError(Exception):
    def __init__(self, status: int, code: str, message: str = ""):
        super().__init__(f"{status} {code}: {message}")
        self.status, self.code, self.message = status, code, message


class ConditionFailed(AwsError):
    """DynamoDB ConditionalCheckFailedException."""


@dataclass
class Credentials:
    access_key: str
    secret_key: str
    token: str | None = None
    expiration: datetime | None = None


@dataclass
class Response:
    status: int
    headers: dict[str, str]  # lower-cased names
    body: bytes


# ---------------------------------------------------------------- credentials

def credentials_from_environment() -> Credentials | None:
    key, secret = os.environ.get("AWS_ACCESS_KEY_ID"), os.environ.get("AWS_SECRET_ACCESS_KEY")
    if not key or not secret:
        return None
    return Credentials(key, secret, os.environ.get("AWS_SESSION_TOKEN") or None)


def _imds_http(method: str, url: str, headers: dict[str, str]) -> tuple[int, str]:
    req = urllib.request.Request(url, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=2) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as err:
        return err.code, ""


Http = Callable[[str, str, dict[str, str]], tuple[int, str]]


def imds_get(path: str, http: Http = _imds_http) -> str | None:
    """GET an IMDSv2 metadata path (e.g. 'instance-id'); None on 404."""
    status, token = http("PUT", f"{IMDS}/latest/api/token",
                         {"X-aws-ec2-metadata-token-ttl-seconds": "21600"})
    if status != 200:
        raise AwsError(status, "ImdsToken", "could not obtain IMDSv2 token")
    status, text = http("GET", f"{IMDS}/latest/meta-data/{path.lstrip('/')}",
                        {"X-aws-ec2-metadata-token": token})
    if status == 404:
        return None
    if status != 200:
        raise AwsError(status, "ImdsError", path)
    return text


def credentials_from_imds(http: Http = _imds_http) -> Credentials:
    base = "iam/security-credentials/"
    role = (imds_get(base, http) or "").strip().splitlines()
    if not role:
        raise AwsError(404, "NoInstanceRole", "no IAM role attached to instance")
    doc = json.loads(imds_get(base + role[0], http) or "{}")
    exp = datetime.strptime(doc["Expiration"], "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)
    return Credentials(doc["AccessKeyId"], doc["SecretAccessKey"], doc["Token"], exp)


def default_credentials() -> Credentials:
    """Environment variables first, then the instance role via IMDSv2."""
    return credentials_from_environment() or credentials_from_imds()


def _utcnow() -> datetime:
    return datetime.now(timezone.utc)


class CredentialSource:
    """Caches credentials from `fetch`, refreshing within 5 minutes of expiry."""

    def __init__(self, fetch: Callable[[], Credentials] = default_credentials,
                 clock: Callable[[], datetime] = _utcnow):
        self._fetch, self._clock, self._cached = fetch, clock, None

    def get(self) -> Credentials:
        c = self._cached
        if c is None or (c.expiration and c.expiration - self._clock() <= timedelta(minutes=5)):
            c = self._cached = self._fetch()
        return c


# ------------------------------------------------------------------ SigV4

def _hmac(key: bytes, msg: str) -> bytes:
    return hmac.new(key, msg.encode(), hashlib.sha256).digest()


def _enc(s: str) -> str:
    return quote(s, safe="-_.~")  # RFC 3986 unreserved set


def sign(method: str, url: str, headers: dict[str, str], body: bytes, service: str,
         region: str, credentials: Credentials, now: datetime) -> dict[str, str]:
    """Return the headers to add (Authorization, X-Amz-Date, ...) for a SigV4 request.

    `url` paths must already be percent-encoded once. For s3 the canonical URI is
    that path as-is (S3 never double-encodes). For other services AWS says to
    encode again; the services used here only use path "/", where it is a no-op,
    but the code does apply the second encoding.
    """
    parts = urlsplit(url)
    stamp = now.astimezone(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    date = stamp[:8]
    added = {"X-Amz-Date": stamp}
    all_headers = {k.lower(): " ".join(str(v).split()) for k, v in headers.items()}
    payload_hash = all_headers.get("x-amz-content-sha256") or hashlib.sha256(body).hexdigest()
    if service == "s3":
        added["X-Amz-Content-Sha256"] = payload_hash
    if credentials.token:
        added["X-Amz-Security-Token"] = credentials.token
    all_headers.update({k.lower(): v for k, v in added.items()})
    all_headers["host"] = parts.netloc
    names = sorted(all_headers)
    canon_headers = "".join(f"{n}:{all_headers[n]}\n" for n in names)
    signed = ";".join(names)
    path = parts.path or "/"
    canon_uri = path if service == "s3" else quote(path, safe="/-_.~")
    pairs = sorted((_enc(k), _enc(v)) for k, v in parse_qsl(parts.query, keep_blank_values=True))
    canon_query = "&".join(f"{k}={v}" for k, v in pairs)
    canonical = "\n".join([method, canon_uri, canon_query, canon_headers, signed, payload_hash])
    scope = f"{date}/{region}/{service}/aws4_request"
    to_sign = "\n".join(["AWS4-HMAC-SHA256", stamp, scope,
                         hashlib.sha256(canonical.encode()).hexdigest()])
    key = ("AWS4" + credentials.secret_key).encode()
    for part in (date, region, service, "aws4_request"):
        key = _hmac(key, part)
    sig = hmac.new(key, to_sign.encode(), hashlib.sha256).hexdigest()
    added["Authorization"] = (f"AWS4-HMAC-SHA256 Credential={credentials.access_key}/{scope}, "
                              f"SignedHeaders={signed}, Signature={sig}")
    return added



def presign_s3(bucket: str, key: str, region: str, credentials: Credentials, now: datetime,
               expires: int = 3600, host: str | None = None, method: str = "GET") -> str:
    """A pre-signed URL (query-string SigV4), so a VM with no AWS tooling can GET or PUT one object."""
    host = host or f"{bucket}.s3.{region}.amazonaws.com"
    stamp = now.astimezone(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    scope = f"{stamp[:8]}/{region}/s3/aws4_request"
    path = "/" + quote(key, safe="/-_.~")
    query = {"X-Amz-Algorithm": "AWS4-HMAC-SHA256", "X-Amz-Credential": f"{credentials.access_key}/{scope}",
             "X-Amz-Date": stamp, "X-Amz-Expires": str(expires), "X-Amz-SignedHeaders": "host"}
    if credentials.token:
        query["X-Amz-Security-Token"] = credentials.token
    canon_query = "&".join(f"{_enc(k)}={_enc(v)}" for k, v in sorted(query.items()))
    canonical = "\n".join([method, path, canon_query, f"host:{host}\n", "host", "UNSIGNED-PAYLOAD"])
    to_sign = "\n".join(["AWS4-HMAC-SHA256", stamp, scope, hashlib.sha256(canonical.encode()).hexdigest()])
    signing = ("AWS4" + credentials.secret_key).encode()
    for part in (stamp[:8], region, "s3", "aws4_request"):
        signing = _hmac(signing, part)
    signature = hmac.new(signing, to_sign.encode(), hashlib.sha256).hexdigest()
    return f"https://{host}{path}?{canon_query}&X-Amz-Signature={signature}"

# ------------------------------------------------------------------ transport

Send = Callable[[str, str, dict[str, str], bytes, "str | None"], Response]


def urllib_send(method: str, url: str, headers: dict[str, str], body: bytes,
                sink: str | None, timeout: float = 60) -> Response:
    """Real HTTP send; streams 2xx bodies into `sink` when given."""
    req = urllib.request.Request(url, data=body or None, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            hdrs = {k.lower(): v for k, v in resp.headers.items()}
            if sink:
                with open(sink, "wb") as out:
                    while chunk := resp.read(1 << 20):
                        out.write(chunk)
                return Response(resp.status, hdrs, b"")
            return Response(resp.status, hdrs, resp.read())
    except urllib.error.HTTPError as err:
        return Response(err.code, {k.lower(): v for k, v in err.headers.items()}, err.read())


def _strip_ns(root: ET.Element) -> ET.Element:
    for el in root.iter():
        el.tag = el.tag.rsplit("}", 1)[-1]
    return root


def parse_error(body: bytes) -> tuple[str, str]:
    """Extract (code, message) from a JSON or XML AWS error body."""
    text = body.decode(errors="replace")
    try:
        doc = json.loads(text)
        if isinstance(doc, dict):
            code = str(doc.get("__type") or doc.get("Code") or "").split("#")[-1]
            return code, str(doc.get("message") or doc.get("Message") or "")
    except ValueError:
        pass
    try:
        root = _strip_ns(ET.fromstring(text))
        err = root if root.tag == "Error" else root.find(".//Error")
        if err is not None:
            return err.findtext("Code") or "", err.findtext("Message") or ""
    except ET.ParseError:
        pass
    return "", text[:200]


def flatten(prefix: str, value: Any) -> dict[str, str]:
    """EC2 query encoding: lists are 1-indexed (P.1), dicts nest (P.Key)."""
    if isinstance(value, dict):
        out: dict[str, str] = {}
        for k, v in value.items():
            out.update(flatten(f"{prefix}.{k}", v))
        return out
    if isinstance(value, (list, tuple)):
        out = {}
        for i, v in enumerate(value, 1):
            out.update(flatten(f"{prefix}.{i}", v))
        return out
    if isinstance(value, bool):
        value = "true" if value else "false"
    return {prefix: str(value)}


# ------------------------------------------------------------------ client

class Client:
    def __init__(self, region: str, credentials_source: CredentialSource, timeout: float = 60,
                 send: Send | None = None):
        self.region, self.source, self.timeout = region, credentials_source, timeout
        self._send: Send = send or (lambda m, u, h, b, s: urllib_send(m, u, h, b, s, timeout))
        self._sleep = time.sleep
        self.counts: dict[str, int] = {}

    def _request(self, method: str, service: str, host: str, path: str,
                 query: dict[str, str] | None = None, headers: dict[str, str] | None = None,
                 body: bytes = b"", sink: str | None = None) -> Response:
        """Signed HTTPS request with retries; raises AwsError on failure."""
        url = f"https://{host}{path}"
        if query:
            url += "?" + "&".join(f"{_enc(k)}={_enc(v)}" for k, v in query.items())
        for attempt in range(MAX_ATTEMPTS):
            hdrs = dict(headers or {})
            hdrs.update(sign(method, url, hdrs, body, service, self.region,
                             self.source.get(), _utcnow()))
            self.counts[service] = self.counts.get(service, 0) + 1
            code = msg = ""
            try:
                resp: Response | None = self._send(method, url, hdrs, body, sink)
            except (OSError, http.client.HTTPException):
                resp, retry = None, True
            else:
                if resp.status < 300:
                    return resp
                code, msg = parse_error(resp.body)
                retry = resp.status in (500, 502, 503, 504) or (
                    resp.status == 400 and any(m in code for m in THROTTLE_MARKERS))
            if retry and attempt < MAX_ATTEMPTS - 1:
                self._sleep(min(20.0, 0.1 * 2 ** attempt) * (0.5 + random.random()))
                continue
            if resp is None:
                raise AwsError(0, "ConnectionError", "connection failed after retries")
            raise AwsError(resp.status, code, msg)
        raise AssertionError("unreachable")

    # DynamoDB
    def dynamodb(self, op: str, payload: dict) -> dict:
        headers = {"Content-Type": "application/x-amz-json-1.0",
                   "X-Amz-Target": f"DynamoDB_20120810.{op}"}
        try:
            resp = self._request("POST", "dynamodb", f"dynamodb.{self.region}.amazonaws.com", "/",
                                 headers=headers, body=json.dumps(payload).encode())
        except AwsError as err:
            if err.code == "ConditionalCheckFailedException":
                raise ConditionFailed(err.status, err.code, err.message) from None
            raise
        return json.loads(resp.body or b"{}")

    # SSM
    def ssm_get_parameter(self, name: str) -> str:
        resp = self._request("POST", "ssm", f"ssm.{self.region}.amazonaws.com", "/",
                             headers={"Content-Type": "application/x-amz-json-1.1",
                                      "X-Amz-Target": "AmazonSSM.GetParameter"},
                             body=json.dumps({"Name": name}).encode())
        return json.loads(resp.body)["Parameter"]["Value"]

    # EC2
    def ec2(self, action: str, params: dict | None = None) -> ET.Element:
        form: dict[str, str] = {"Action": action, "Version": "2016-11-15"}
        for k, v in (params or {}).items():
            form.update(flatten(k, v))
        body = "&".join(f"{_enc(k)}={_enc(v)}" for k, v in form.items()).encode()
        resp = self._request("POST", "ec2", f"ec2.{self.region}.amazonaws.com", "/",
                             headers={"Content-Type": "application/x-www-form-urlencoded; charset=utf-8"},
                             body=body)
        return _strip_ns(ET.fromstring(resp.body))

    def sts_decode(self, encoded: str) -> str:
        """sts:DecodeAuthorizationMessage: the JSON behind an UnauthorizedOperation's encoded message."""
        body = f"Action=DecodeAuthorizationMessage&Version=2011-06-15&EncodedMessage={_enc(encoded)}".encode()
        resp = self._request("POST", "sts", f"sts.{self.region}.amazonaws.com", "/",
                             headers={"Content-Type": "application/x-www-form-urlencoded; charset=utf-8"},
                             body=body)
        return _strip_ns(ET.fromstring(resp.body)).findtext(".//DecodedMessage") or ""

    # S3
    def _s3(self, method: str, bucket: str, key: str, **kw: Any) -> Response:
        return self._request(method, "s3", f"{bucket}.s3.{self.region}.amazonaws.com",
                             "/" + quote(key, safe="/-_.~"), **kw)

    def s3_put(self, bucket: str, key: str, data: bytes | str | os.PathLike,
               content_type: str = "application/octet-stream") -> None:
        """Upload bytes or a file; files over PART_SIZE use multipart, streamed from disk."""
        ctype = {"Content-Type": content_type}
        if isinstance(data, (bytes, bytearray)):
            self._s3("PUT", bucket, key, headers=ctype, body=bytes(data))
            return
        if os.path.getsize(data) <= PART_SIZE:
            with open(data, "rb") as f:
                self._s3("PUT", bucket, key, headers=ctype, body=f.read())
            return
        init = _strip_ns(ET.fromstring(
            self._s3("POST", bucket, key, query={"uploads": ""}, headers=ctype).body))
        upload_id = init.findtext("UploadId") or ""
        try:
            parts = []
            with open(data, "rb") as f:
                while chunk := f.read(PART_SIZE):
                    n = len(parts) + 1
                    # UNSIGNED-PAYLOAD is valid for S3 over HTTPS.
                    r = self._s3("PUT", bucket, key,
                                 query={"partNumber": str(n), "uploadId": upload_id},
                                 headers={"X-Amz-Content-Sha256": "UNSIGNED-PAYLOAD"}, body=chunk)
                    parts.append((n, r.headers["etag"]))
            xml = "<CompleteMultipartUpload>" + "".join(
                f"<Part><PartNumber>{n}</PartNumber><ETag>{e}</ETag></Part>" for n, e in parts
            ) + "</CompleteMultipartUpload>"
            done = self._s3("POST", bucket, key, query={"uploadId": upload_id},
                            headers={"Content-Type": "application/xml"}, body=xml.encode())
            if b"<Error>" in done.body:  # S3 may answer 200 with an error body
                code, msg = parse_error(done.body)
                raise AwsError(200, code, msg)
        except BaseException:
            try:
                self._s3("DELETE", bucket, key, query={"uploadId": upload_id})
            except (AwsError, OSError):
                pass
            raise

    def s3_get(self, bucket: str, key: str, dest_path: str | None = None) -> bytes | None:
        """Fetch an object; streams to dest_path if given (returns b""). None on 404."""
        try:
            return self._s3("GET", bucket, key, sink=dest_path).body
        except AwsError as err:
            if err.status == 404:
                return None
            raise

    def s3_head(self, bucket: str, key: str) -> dict[str, str] | None:
        """Response headers (lower-cased) or None on 404."""
        try:
            return self._s3("HEAD", bucket, key).headers
        except AwsError as err:
            if err.status == 404:
                return None
            raise
