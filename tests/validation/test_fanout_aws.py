"""The dependency-free AWS client (validation/fanout/aws.py); no network."""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from validation.fanout import aws  # noqa: E402

UTC = timezone.utc


def signature(headers: dict[str, str]) -> str:
    return headers["Authorization"].rsplit("Signature=", 1)[1]


class SigV4Tests(unittest.TestCase):
    creds = aws.Credentials("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY")
    now = datetime(2015, 8, 30, 12, 36, 0, tzinfo=UTC)

    def test_get_vanilla(self):
        h = aws.sign("GET", "https://example.amazonaws.com/", {}, b"", "service",
                     "us-east-1", self.creds, self.now)
        self.assertEqual(h["X-Amz-Date"], "20150830T123600Z")
        self.assertIn("SignedHeaders=host;x-amz-date,", h["Authorization"])
        self.assertIn("Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request",
                      h["Authorization"])
        self.assertEqual(signature(h),
                         "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31")

    def test_get_vanilla_query_order_key_case(self):
        h = aws.sign("GET", "https://example.amazonaws.com/?Param2=value2&Param1=value1",
                     {}, b"", "service", "us-east-1", self.creds, self.now)
        self.assertEqual(signature(h),
                         "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500")

    def test_s3_get_object_with_range(self):
        creds = aws.Credentials("AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY")
        h = aws.sign("GET", "https://examplebucket.s3.amazonaws.com/test.txt",
                     {"Range": "bytes=0-9"}, b"", "s3", "us-east-1", creds,
                     datetime(2013, 5, 24, tzinfo=UTC))
        self.assertEqual(h["X-Amz-Content-Sha256"],
                         "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        self.assertIn("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,",
                      h["Authorization"])
        self.assertEqual(signature(h),
                         "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41")

    def test_session_token_is_added_and_signed(self):
        creds = aws.Credentials("A", "S", token="tok")
        h = aws.sign("GET", "https://example.amazonaws.com/", {}, b"", "service",
                     "us-east-1", creds, self.now)
        self.assertEqual(h["X-Amz-Security-Token"], "tok")
        self.assertIn("x-amz-security-token", h["Authorization"])


class FlattenTests(unittest.TestCase):
    def test_nested(self):
        self.assertEqual(
            aws.flatten("Filter", [{"Name": "tag:a", "Value": ["x", "y"]}, {"Name": "b"}]),
            {"Filter.1.Name": "tag:a", "Filter.1.Value.1": "x", "Filter.1.Value.2": "y",
             "Filter.2.Name": "b"})

    def test_scalars(self):
        self.assertEqual(aws.flatten("A", True), {"A": "true"})
        self.assertEqual(aws.flatten("A", 3), {"A": "3"})
        self.assertEqual(aws.flatten("A", {"B": {"C": 1}}), {"A.B.C": "1"})


class FakeSend:
    """Replays queued Responses (or exceptions) and records every call."""

    def __init__(self, *script):
        self.script, self.calls = list(script), []

    def __call__(self, method, url, headers, body, sink):
        self.calls.append((method, url, headers, body, sink))
        item = self.script.pop(0)
        if isinstance(item, Exception):
            raise item
        return item


def ok(body=b"", **headers):
    return aws.Response(200, {k.lower(): v for k, v in headers.items()}, body)


def client(*script):
    creds = aws.Credentials("AK", "SK")
    c = aws.Client("us-east-1", aws.CredentialSource(lambda: creds), send=FakeSend(*script))
    c._sleep = lambda _s: None
    return c


class RequestTests(unittest.TestCase):
    def test_dynamodb_success_and_headers(self):
        c = client(ok(b'{"Item": {}}'))
        self.assertEqual(c.dynamodb("GetItem", {"TableName": "t"}), {"Item": {}})
        method, url, headers, body, _ = c._send.calls[0]
        self.assertEqual((method, url), ("POST", "https://dynamodb.us-east-1.amazonaws.com/"))
        self.assertEqual(headers["X-Amz-Target"], "DynamoDB_20120810.GetItem")
        self.assertEqual(headers["Content-Type"], "application/x-amz-json-1.0")
        self.assertEqual(json.loads(body), {"TableName": "t"})
        self.assertEqual(c.counts, {"dynamodb": 1})

    def test_condition_failed_mapping(self):
        err = aws.Response(400, {}, json.dumps(
            {"__type": "com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException",
             "message": "nope"}).encode())
        c = client(err)
        with self.assertRaises(aws.ConditionFailed) as cm:
            c.dynamodb("PutItem", {})
        self.assertEqual((cm.exception.status, cm.exception.message), (400, "nope"))
        self.assertEqual(c.counts["dynamodb"], 1)  # not retried

    def test_other_error_is_aws_error(self):
        c = client(aws.Response(400, {}, b'{"__type":"x#ValidationException","message":"bad"}'))
        with self.assertRaises(aws.AwsError) as cm:
            c.dynamodb("Query", {})
        self.assertNotIsInstance(cm.exception, aws.ConditionFailed)
        self.assertEqual(cm.exception.code, "ValidationException")

    def test_retries_5xx_throttle_and_connection_errors(self):
        throttle = aws.Response(
            400, {}, b'{"__type":"com.amazon#ProvisionedThroughputExceededException"}')
        c = client(aws.Response(503, {}, b""), ConnectionResetError("x"), throttle, ok(b"{}"))
        self.assertEqual(c.dynamodb("Scan", {}), {})
        self.assertEqual(c.counts["dynamodb"], 4)

    def test_gives_up_after_five_attempts(self):
        c = client(*[aws.Response(500, {}, b"")] * 5)
        with self.assertRaises(aws.AwsError) as cm:
            c.dynamodb("Scan", {})
        self.assertEqual(cm.exception.status, 500)
        self.assertEqual(c.counts["dynamodb"], 5)

    def test_connection_failure_raises_after_retries(self):
        c = client(*[OSError("down")] * 5)
        with self.assertRaises(aws.AwsError) as cm:
            c.dynamodb("Scan", {})
        self.assertEqual(cm.exception.code, "ConnectionError")

    def test_ec2_strips_namespaces_and_parses_errors(self):
        xml = (b'<R xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">'
               b'<instancesSet><item><instanceId>i-1</instanceId></item></instancesSet></R>')
        c = client(ok(xml))
        root = c.ec2("DescribeInstances", {"InstanceId": ["i-1"]})
        self.assertEqual(root.findtext("instancesSet/item/instanceId"), "i-1")
        body = c._send.calls[0][3].decode()
        self.assertIn("Action=DescribeInstances&Version=2016-11-15&InstanceId.1=i-1", body)
        err = (b"<Response><Errors><Error><Code>InvalidParameterValue</Code>"
               b"<Message>m</Message></Error></Errors></Response>")
        c = client(aws.Response(400, {}, err))
        with self.assertRaises(aws.AwsError) as cm:
            c.ec2("RunInstances")
        self.assertEqual((cm.exception.code, cm.exception.message), ("InvalidParameterValue", "m"))

    def test_ssm(self):
        c = client(ok(b'{"Parameter":{"Value":"v"}}'))
        self.assertEqual(c.ssm_get_parameter("/p"), "v")
        self.assertEqual(c._send.calls[0][2]["X-Amz-Target"], "AmazonSSM.GetParameter")


class S3Tests(unittest.TestCase):
    def test_small_put_and_404s(self):
        c = client(ok(), aws.Response(404, {}, b""), aws.Response(404, {}, b""))
        c.s3_put("b", "dir/a b.txt", b"hi", "text/plain")
        method, url, headers, body, _ = c._send.calls[0]
        self.assertEqual((method, url, body),
                         ("PUT", "https://b.s3.us-east-1.amazonaws.com/dir/a%20b.txt", b"hi"))
        self.assertEqual(headers["Content-Type"], "text/plain")
        self.assertIsNone(c.s3_get("b", "k"))
        self.assertIsNone(c.s3_head("b", "k"))

    def test_get_streams_to_dest(self):
        c = client(ok())
        c.s3_get("b", "k", "/some/dest")
        self.assertEqual(c._send.calls[0][4], "/some/dest")

    def test_multipart_upload(self):
        init = b"<InitiateMultipartUploadResult xmlns='x'><UploadId>U1</UploadId></InitiateMultipartUploadResult>"
        c = client(ok(init), ok(etag='"e1"'), ok(etag='"e2"'), ok(etag='"e3"'),
                   ok(b"<CompleteMultipartUploadResult/>"))
        with tempfile.NamedTemporaryFile() as f, mock.patch.object(aws, "PART_SIZE", 4):
            f.write(b"0123456789")
            f.flush()
            c.s3_put("b", "big", f.name)
        calls = c._send.calls
        self.assertTrue(calls[0][1].endswith("/big?uploads="))
        self.assertEqual([x[3] for x in calls[1:4]], [b"0123", b"4567", b"89"])
        self.assertTrue(calls[2][1].endswith("partNumber=2&uploadId=U1"))
        self.assertEqual(calls[1][2]["X-Amz-Content-Sha256"], "UNSIGNED-PAYLOAD")
        self.assertEqual(calls[4][0], "POST")
        self.assertIn(b"<PartNumber>3</PartNumber><ETag>\"e3\"</ETag>", calls[4][3])

    def test_multipart_aborts_on_failure(self):
        init = b"<InitiateMultipartUploadResult><UploadId>U1</UploadId></InitiateMultipartUploadResult>"
        c = client(ok(init), aws.Response(403, {}, b"<Error><Code>AccessDenied</Code></Error>"),
                   ok())  # abort response
        with tempfile.NamedTemporaryFile() as f, mock.patch.object(aws, "PART_SIZE", 4):
            f.write(b"0123456789")
            f.flush()
            with self.assertRaises(aws.AwsError) as cm:
                c.s3_put("b", "big", f.name)
        self.assertEqual(cm.exception.code, "AccessDenied")
        method, url = c._send.calls[-1][:2]
        self.assertEqual(method, "DELETE")
        self.assertTrue(url.endswith("uploadId=U1"))


class ImdsTests(unittest.TestCase):
    def fake_http(self, expirations):
        calls = []
        role_doc = lambda: json.dumps({"AccessKeyId": f"AK{len(calls)}", "SecretAccessKey": "S",
                                       "Token": "T", "Expiration": expirations.pop(0)})

        def http(method, url, headers):
            calls.append((method, url, headers))
            if method == "PUT":
                self.assertEqual(headers["X-aws-ec2-metadata-token-ttl-seconds"], "21600")
                return 200, "tok"
            self.assertEqual(headers["X-aws-ec2-metadata-token"], "tok")
            if url.endswith("security-credentials/"):
                return 200, "role\n"
            if url.endswith("security-credentials/role"):
                return 200, role_doc()
            if url.endswith("instance-id"):
                return 200, "i-123"
            return 404, ""

        return http, calls

    def test_imds_get(self):
        http, _ = self.fake_http([])
        self.assertEqual(aws.imds_get("instance-id", http), "i-123")
        self.assertIsNone(aws.imds_get("spot/instance-action", http))

    def test_credentials_from_imds(self):
        http, _ = self.fake_http(["2030-01-01T06:00:00Z"])
        c = aws.credentials_from_imds(http)
        self.assertEqual((c.secret_key, c.token), ("S", "T"))
        self.assertEqual(c.expiration, datetime(2030, 1, 1, 6, tzinfo=UTC))

    def test_refresh_within_five_minutes_of_expiry(self):
        http, calls = self.fake_http(["2030-01-01T06:00:00Z", "2030-01-01T12:00:00Z"])
        now = [datetime(2030, 1, 1, 0, tzinfo=UTC)]
        src = aws.CredentialSource(lambda: aws.credentials_from_imds(http), clock=lambda: now[0])
        first = src.get()
        now[0] += timedelta(hours=5, minutes=50)
        self.assertIs(src.get(), first)  # 10 minutes left: cached
        n = len(calls)
        now[0] += timedelta(minutes=6)  # 4 minutes left: refresh
        second = src.get()
        self.assertNotEqual(second.access_key, first.access_key)
        self.assertGreater(len(calls), n)
        self.assertIs(src.get(), second)

    def test_environment(self):
        env = {"AWS_ACCESS_KEY_ID": "a", "AWS_SECRET_ACCESS_KEY": "b", "AWS_SESSION_TOKEN": "c"}
        with mock.patch.dict("os.environ", env, clear=True):
            self.assertEqual(aws.credentials_from_environment(), aws.Credentials("a", "b", "c"))
            self.assertEqual(aws.default_credentials().access_key, "a")
        with mock.patch.dict("os.environ", {}, clear=True):
            self.assertIsNone(aws.credentials_from_environment())


class PresignTest(unittest.TestCase):
    def test_aws_documentation_example(self):
        # AWS S3 docs, "Authenticating Requests: Using Query Parameters" example.
        creds = aws.Credentials("AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY")
        from datetime import datetime, timezone
        url = aws.presign_s3("examplebucket", "test.txt", "us-east-1", creds,
                             datetime(2013, 5, 24, tzinfo=timezone.utc), expires=86400,
                             host="examplebucket.s3.amazonaws.com")
        self.assertTrue(url.endswith(
            "X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"), url)



class ImdsPathTest(unittest.TestCase):
    def test_callers_pass_paths_relative_to_meta_data(self):
        # imds_get adds /latest/meta-data/ itself; a full path asks for a path that does not exist.
        for module in sorted((ROOT / "validation" / "fanout").glob("*.py")):
            with self.subTest(module.name):
                self.assertNotIn('imds_get("/latest', module.read_text())

if __name__ == "__main__":
    unittest.main()
