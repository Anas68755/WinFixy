# Code signing WinFixy releases

The release workflow (`.github/workflows/release.yml`) signs `winfixy.exe` when two
repository secrets exist. Without them it publishes an unsigned build, exactly as before.

The file is signed **before** its SHA-256 is computed, attested and uploaded to
VirusTotal, so the checksum, the attestation and the VirusTotal report all describe
the signed file.

## 1. Add the secrets

1. Get a code-signing certificate as a `.pfx` file (see "Which certificate?" below).
2. Convert it to base64 on your PC (PowerShell) — this copies it to the clipboard:

   ```powershell
   [Convert]::ToBase64String([IO.File]::ReadAllBytes("C:\path\to\codesign.pfx")) | Set-Clipboard
   ```

3. In the GitHub repository open **Settings → Secrets and variables → Actions → New repository secret** and add:

   | Name | Value |
   | --- | --- |
   | `SIGNING_CERT_BASE64` | the base64 text from the clipboard |
   | `SIGNING_CERT_PASSWORD` | the password of the `.pfx` |

4. Push a version tag (`git tag v1.0.1 && git push origin v1.0.1`). The run summary shows
   the signer and thumbprint, and the release notes say who signed the build.

The certificate is written to the runner's temporary folder, used once and deleted in a
`finally` block. Never commit a `.pfx` — `.gitignore` already blocks `*.pfx`, `*.p12` and `*.snk`.

## 2. Which certificate?

- **Self-signed (testing only).** Proves the pipeline works but is *not* trusted by
  Windows and does **not** remove SmartScreen warnings. Create one with:

  ```powershell
  $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=WinFixy Test" `
    -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 `
    -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(2)
  $pw = Read-Host -AsSecureString "PFX password"
  Export-PfxCertificate -Cert $cert -FilePath .\winfixy-test.pfx -Password $pw
  ```

  The workflow detects a self-signed certificate and only warns when the signature does
  not chain to a trusted root.
- **Publicly trusted certificate (for real releases).** Since 1 June 2023 the CA/Browser
  Forum rules require the private key of newly issued code-signing certificates to live on
  certified hardware (a token, an HSM or a cloud signing service). Many certificate
  authorities therefore no longer hand out a downloadable `.pfx`. If your CA delivers a
  `.pfx`, this workflow works as is. If it delivers a hardware token or a cloud key
  instead, use that provider's own GitHub Action in place of the signtool step.
  Free options for open-source projects exist (for example the SignPath Foundation and
  Microsoft's Trusted Signing service) — check their current eligibility rules.
- Even a validly signed new program can show a SmartScreen warning until it has built up
  reputation. A signature makes the publisher visible and lets reputation follow you
  across releases.

## 3. Verify a signed download

```powershell
Get-AuthenticodeSignature .\winfixy.exe | Format-List Status, SignerCertificate, TimeStamperCertificate
```

`Status : Valid` means the signature is intact and trusted. The timestamp keeps the
signature valid after the certificate itself expires.

## 4. Rotating or revoking

Replace both secrets with the new certificate's values. If a key is ever exposed, revoke the
certificate with your CA first, then rotate the secrets.
