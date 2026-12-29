# In the guest root, before the first try.
echo '/dev/vda / ext4 defaults 0 1' >etc/fstab
echo signin >etc/hostname
printf '127.0.0.1 localhost signin\n' >etc/hosts
chroot . useradd -m -s /bin/bash tester
mkdir -p etc/systemd/logind.conf.d
printf '[Login]\nUserStopDelaySec=0\n' >etc/systemd/logind.conf.d/disposable.conf
set +x
echo 'Creating a random, VM-only password'
(umask 077; python3 -c 'import secrets; print(secrets.token_hex(8))' >root/password)
printf 'tester:%s\n' "$(cat root/password)" | chroot . chpasswd
set -x
mkdir -p home/tester/.config/autostart
echo yes >home/tester/.config/gnome-initial-setup-done
cat >home/tester/.config/autostart/count.desktop <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Count test letters
Exec=/usr/local/bin/counter
DESKTOP
# GNOME opens its overview after a sign-in, and no window has the keyboard there.
mkdir -p usr/share/gnome-shell/modes home/tester/.config/environment.d
echo '{"parentMode":"user","hasOverview":false}' >usr/share/gnome-shell/modes/counter.json
echo GNOME_SHELL_SESSION_MODE=counter >home/tester/.config/environment.d/counter.conf
chroot . chown -R tester:tester /home/tester
cat >etc/systemd/system/probe.service <<'SERVICE'
[Unit]
After=systemd-logind.service systemd-user-sessions.service
Wants=systemd-logind.service
[Service]
Environment=LAMINAR_TRIAL=linux-login
ExecStart=/usr/bin/python3 -u /usr/local/bin/probe.py
StandardOutput=journal+console
StandardError=journal+console
SERVICE
ln -sf ../probe.service etc/systemd/system/multi-user.target.wants/probe.service
