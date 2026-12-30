"""Upload one file to S3 with this VM's role: python3 -m validation.fanout.put BUCKET KEY FILE."""

import sys

from validation.fanout import aws

if __name__ == "__main__":
    bucket, key, path = sys.argv[1:4]
    aws.Client("us-east-1", aws.CredentialSource()).s3_put(bucket, key, path, "text/plain")
