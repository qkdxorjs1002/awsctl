# EC2 access

[Documentation](../README.md) · [한국어](ec2-access.ko.md)

## Find an instance and open a shell

1. Select a profile and press `i` to open the region picker. The region configured in the AWS profile takes priority. For a profile without a region, awsctl prefills its last confirmed EC2 region, even after a restart. Press `Enter` to load instances in the selected region.
2. To choose a different region, use `↑` / `↓` to open the dropdown. The **Last selected** entry appears first when that profile has a recent EC2 region. To filter the list, use `Ctrl+U` and type a prefix such as `ap-northeast-`. Press `Enter` to load the highlighted region, or `Tab` to fill the field before confirming. You can also type a full code directly. `Esc` closes the dropdown. The EC2 page shows the profile, AWS account ID, and region.
3. Use `g` to reopen the picker with the current EC2 region. Changing it applies to the EC2 view only. Press `r` to refresh or `/` to search by name or ID. Highlight a search suggestion and press `Enter` to select that instance. When the SSM lookup fails, the EC2 list remains available and SSM status shows as **Unknown**.
4. Select an instance and press `Enter`. Choose SSM or SSH with `←` / `→`. For SSH, enter a host, `user@host`, or an alias from your SSH config. Press `Enter` to connect. The shell opens in the current terminal. Run `exit` to return to the same EC2 view.

## Forward a port in the background

On a selected instance, press `f` and choose a method. In the shell and forwarding forms, `↑` / `↓` opens the dropdown for the current field. Suggestions include available instance addresses and common port numbers. Press `Enter` to fill a highlighted suggestion, or `Tab` to fill it and advance. Review the completed form before connecting or starting a tunnel.

| Method | Where traffic goes |
| --- | --- |
| **SSM · Instance port** | A port on the selected instance. |
| **SSM · Remote host** | A hostname or IP and port reachable from the selected instance. |
| **SSH** | A hostname or IP and port reachable from the SSH destination you enter. Enter `127.0.0.1` as the remote host for a service bound to loopback on the SSH server. |

Enter the local and remote ports, then press `Enter` to review the route. Press `Enter` again to start, or `Esc` to edit. The local endpoint uses loopback. For SSH forwarding, connect your local client to `127.0.0.1:<port>`.

Press `t` from the profile or EC2 list to view all tunnels. Each tunnel connects independently, so you can start another, switch profiles, or open a shell while the others run. **Open** means the local port is ready. Use your application client to verify the service behind it. Press `Enter` for details or `x` to close the selected tunnel.

The list keeps up to 20 recently opened routes in **History**, including after an app restart. Select an entry and press `r` to review the profile, region, and route. Press `Enter` to start a new tunnel with those settings, or `Esc` to return to the list.

Press `q` to exit. With active tunnels, the confirmation shows how many will close and defaults to **Cancel**. Select **Quit** to close every tunnel, including ones still connecting. If AWS can't confirm SSM session termination, awsctl reports it after closing the local tunnel.

## Requirements

- **Inventory:** AWS CLI v2 and credentials for the selected account. The profile needs `ec2:DescribeInstances` to list instances and `ssm:DescribeInstanceInformation` to show SSM status. [AWS CLI SSM reference](https://docs.aws.amazon.com/cli/latest/reference/ssm/describe-instance-information.html)
- **SSM:** Install the Session Manager plugin locally. The instance must be managed by Systems Manager, and the profile needs `ssm:StartSession` for the instance and applicable session document, plus `ssm:TerminateSession` for its sessions. Port forwarding to the instance requires SSM Agent 2.3.672.0 or later. Forwarding to a remote host requires 3.1.1374.0 or later and network reachability from the instance. [Session Manager prerequisites](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-prerequisites.html) · [Start a session](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-sessions-start.html)
- **SSH:** Use OpenSSH and an existing route to the host. Background forwarding uses a direct connection, a trusted host key already in `known_hosts`, and authentication that can complete without prompts, such as a key loaded in `ssh-agent`. Interactive shells use your OpenSSH configuration, including configured jump hosts. [OpenSSH client configuration](https://man.openbsd.org/ssh_config)
