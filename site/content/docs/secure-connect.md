+++
title = "BACnet Secure Connect (BACnet/SC)"
description = "Check BACnet/SC certificates offline and read a property through a primary or failover hub."
weight = 7
aliases = ["docs/sc-credentials", "docs/sc-read"]

[extra]
group = "Network and security"
terms = "BACnet/SC TLS PKI certificate CRL CSR VMAC UUID failover hub wss"
+++

BACnet/SC carries BACnet in TLS connections to a hub. Every node needs a certificate from the site. Both commands need the feature `sc-node`, which Homebrew includes.

## Check the credentials

Create the key on the computer that will use it, and send only the request (`node.csr`) to the administrator of the site:

```sh
umask 077
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out node.key
openssl req -new -sha256 -key node.key -subj /CN=commissioning-node -out node.csr
```

You get back the certificate and the certificates of the issuers. Check them before you travel:

```sh
bacnet-kit sc-check --cert node.pem --key node.key --issuers site.pem --min-days 30
```

The check works offline. It confirms that the key belongs to the certificate, that one of the issuers signed it directly, that it may be used as a client, and that at least 30 days remain. Add `--crl site.crl.pem` to check for revocation. Without a list, the output says `unknown`.

When a site changes its issuer, put the old and the new issuer into one file and check each certificate against it.

## Read through a hub

```sh
bacnet-kit sc-read wss://hub.example/sc 020000001234 ai:1/present-value \
  --failover wss://backup.example/sc \
  --uuid b530755d-3ba0-4cd4-ba49-b56347009157 \
  --cert node.pem --key node.key --issuers site.pem
```

```text
analog-input:1/present-value  21.5
```

`020000001234` is the address (VMAC) of the device. The UUID identifies your node: generate one with `uuidgen` and keep it.

If the primary hub cannot be reached, the tool tries the failover hub once and says so. If the device refuses the request, that is the answer, and the failover hub is not asked. Each hub gets five seconds (`--timeout`).

## What failed?

| Message names | Check |
| --- | --- |
| TCP connection | Address and port of the hub, firewall |
| TLS peer authentication | The clock of your computer, and that `--issuers` has the direct issuer of the hub's certificate |
| hub did not request the node certificate | The hub does not check its clients, which BACnet/SC requires |
| hub WebSocket upgrade | The path in the URL, and that this is a hub |
| the hub refused | The reason follows, for example a duplicate UUID |
| property read outstanding | The VMAC, and that the device is connected to this hub |

The tool requires TLS 1.3. It does not compare the host name, because BACnet/SC certificates need not contain one.
