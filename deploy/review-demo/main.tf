# Disposable Cinema server for Apple's TestFlight and App Store reviewers.
# `terraform apply` creates everything; `terraform destroy` removes everything.
# No password is a Terraform value: the VM generates them, so state holds none.

terraform {
  required_version = ">= 1.5"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  # Keep state outside the checkout: terraform init -backend-config="path=..."
  backend "local" {}
}

variable "region" {
  type    = string
  default = "us-east-1"
}

variable "name" {
  description = "Prefix for every resource this stack creates."
  type        = string
  default     = "cinema-review-demo"
}

variable "bundle_id" {
  description = "Lightsail size. medium_3_0 is 2 vCPU and 4 GB."
  type        = string
  default     = "medium_3_0"
}

variable "hostname" {
  description = "DNS name already pointed at the static IP. Empty uses <ip>.sslip.io, which needs no DNS change."
  type        = string
  default     = ""
}

variable "ssh_public_key" {
  description = "Public key text allowed to log in as ubuntu."
  type        = string
}

variable "ssh_cidr" {
  description = "The only address range allowed to reach SSH, for example 203.0.113.7/32."
  type        = string
  validation {
    condition     = can(cidrhost(var.ssh_cidr, 0)) && !endswith(var.ssh_cidr, "/0")
    error_message = "Give a CIDR narrower than the whole internet."
  }
}

variable "release_version" {
  description = "Published Cinema release to install."
  type        = string
  default     = "0.12.0"
}

variable "release_sha256" {
  description = "SHA-256 of plurxd_<release_version>-1_amd64.deb, from the release's SHA256SUMS."
  type        = string
  default     = "7a74ff1d2cbab0799e7540e94cfc3558ce040096c7f2e6ee245027a0ea0ac6e4"
}

provider "aws" {
  region = var.region
  default_tags {
    tags = { Project = var.name, ManagedBy = "terraform" }
  }
}

locals {
  hostname = var.hostname != "" ? var.hostname : "${replace(aws_lightsail_static_ip.demo.ip_address, ".", "-")}.sslip.io"
  bootstrap = templatefile("${path.module}/bootstrap.sh.tftpl", {
    hostname = local.hostname
    version  = var.release_version
    sha256   = var.release_sha256
    seed_b64 = base64encode(file("${path.module}/seed.py"))
  })
}

resource "aws_lightsail_static_ip" "demo" {
  name = "${var.name}-ip"
}

resource "aws_lightsail_key_pair" "demo" {
  name       = "${var.name}-key"
  public_key = var.ssh_public_key
}

resource "aws_lightsail_instance" "demo" {
  name              = var.name
  availability_zone = "${var.region}a"
  blueprint_id      = "ubuntu_24_04"
  bundle_id         = var.bundle_id
  key_pair_name     = aws_lightsail_key_pair.demo.name
  # Lightsail may run this text under sh, so hand the real script to bash.
  user_data = "echo ${base64gzip(local.bootstrap)} | base64 -d | gunzip > /root/bootstrap.sh; bash /root/bootstrap.sh > /var/log/cinema-demo.log 2>&1"
}

resource "aws_lightsail_static_ip_attachment" "demo" {
  static_ip_name = aws_lightsail_static_ip.demo.name
  instance_name  = aws_lightsail_instance.demo.name
  lifecycle {
    replace_triggered_by = [aws_lightsail_instance.demo]
  }
}

# Replaces Lightsail's default rules. Cinema itself is never a public port.
resource "aws_lightsail_instance_public_ports" "demo" {
  instance_name = aws_lightsail_instance.demo.name
  port_info {
    protocol  = "tcp"
    from_port = 22
    to_port   = 22
    cidrs     = [var.ssh_cidr]
  }
  port_info {
    protocol  = "tcp"
    from_port = 80
    to_port   = 80
  }
  port_info {
    protocol  = "tcp"
    from_port = 443
    to_port   = 443
  }
  lifecycle {
    replace_triggered_by = [aws_lightsail_instance.demo]
  }
}

output "server_url" {
  value = "https://${local.hostname}"
}

output "ssh" {
  value = "ssh ubuntu@${aws_lightsail_static_ip.demo.ip_address}"
}
