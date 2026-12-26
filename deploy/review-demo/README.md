# Review demo server — one command up, one command down

Companion to [PUBLISHING.md §1](../../docs/PUBLISHING.md#1-the-demo-server--solve-this-before-you-write-any-store-copy),
which says why Apple's reviewers need a public server. This stack is one
AWS Lightsail VM running a published Cinema release behind Caddy with a real
certificate. It holds four Creative Commons films and shares nothing with any
real Cinema server.

It bills by the hour while it exists. The default `medium_3_0` size (4 GB) was
listed at $24 a month in December 2026; destroy it when the review is over.

## Stand it up

You need Terraform and AWS credentials that may manage Lightsail;
[iam-policy.json](iam-policy.json) lists the permissions this stack uses.
Keep the state file outside the checkout: `destroy` needs it. The policy covers
`us-east-1` only; edit it to use another `region`. It covers every Lightsail
resource there, so do not use it in an account with other Lightsail servers.

```sh
cd deploy/review-demo
terraform init -backend-config="path=$HOME/cinema-review-demo.tfstate"
export TF_VAR_ssh_public_key="$(cat ~/.ssh/id_ed25519.pub)"
export TF_VAR_ssh_cidr="$(curl -fsS https://checkip.amazonaws.com)/32"
terraform apply
```

The films take several minutes to download. Cinema is public only after the
library and both accounts exist. If the VM restarts before then, run
`terraform apply -replace=aws_lightsail_instance.demo` to start again. Follow progress with
`sudo tail -f /var/log/cinema-demo.log` over the `ssh` output; the last line is
`cinema review demo ready`.

## Give it to Apple

The username is `review`. The VM generates its password, which is never in
Terraform state:

```sh
$(terraform output -raw ssh) sudo cat /root/cinema-demo/review-password
```

Sign in from a phone and an Apple TV that are off your network, and play a
film, before submitting. Then put the server address (including `https://`),
the username and the password in App Store Connect → TestFlight → Test
Information. Leave the server up until the review ends.

Apple publishes no address list for its reviewers, so ports 80 and 443 stay
open to everyone. `sudo journalctl -u caddy` shows who connected.

## Tear it down

Terraform asks for both `TF_VAR_` values again, so export them first if this is
a new shell.

```sh
terraform destroy
```

This removes the VM, its disk, the static IP, the key pair and the firewall
rules. The passwords go with the disk, so a new server has new ones; update
them in App Store Connect.

## Changing it

- **Another release:** set `release_version` and `release_sha256` together,
  from the release's `SHA256SUMS`. The VM is replaced; the address stays.
- **Your own name:** the default is `<ip>.sslip.io`. To use your DNS name, run
  `terraform apply -target=aws_lightsail_static_ip.demo`, point the name at the
  address, then apply with `hostname` set.
