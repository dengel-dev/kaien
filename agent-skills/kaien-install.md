# Install Kaien on a fresh Linux host

1. Confirm the intended host, admin domain, Docker, DNS and free ports. Keep
   existing installations intact. Never run init over an existing configuration.
2. Follow the [quick start](../README.md#quick-start) for the approved release.
   Verify the controller SHA-256 against the approved digest. The installer
   accepts a local bundle or an HTTPS directory with an explicit `--sha256`.
3. Let the operator enter the admin password and save the one-time agent token
   at the terminal. Do not put either in command arguments, logs or chat.
4. Start the service, run `kaien doctor --config /etc/kaien/kaien.toml` and
   report checks individually. Treat warnings as pending operator checks.
5. Follow [the deployment guide](kaien-deploy.md). Verify what actually serves
   requests and the signed receipt for this operation. Record any missing proof.

## Optional Dengel connection

For a standalone installation, stop after verifying the deployment. If the
operator asked to connect a customer-owned node, follow [Fleet](../docs/fleet.md).

1. Confirm the local image app UUID, health check, HTTPS origin and both
   public keys with the operator. Store runtime secrets and any registry
   credentials on the node.
2. Run `kaien connect dengel` with the app, endpoint and verified public
   keys as shown in Fleet. Hand the terminal to the operator for the
   single-use token. Keep it out of chat and command arguments.
3. Match the node ID, app ID and displayed public key with the pending
   enrollment in Dengel before approval. Keep the connection outbound only.
4. Check `kaien connect status` or `kaien_connection_status`. After the
   first approved release, compare the commit, statement digest, running
   image and signed receipt with Dengel. Report any mismatch separately
   from the connection state.
