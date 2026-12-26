#!/bin/sh
# udhcpc calls this when the network hands out or takes back an address, and
# the steward when a network is gone. METRIC: the lower one of two ways wins.
mkdir -p /run/net
case "$1" in
deconfig)
	ip addr flush dev "$interface"
	rm -f "/run/net/$interface.dns" ;;
bound|renew)
	# the same address again must not cut anyone off
	if ! ip addr show dev "$interface" | grep -q "inet $ip/${mask:-24} "; then
		ip addr flush dev "$interface"
		ip addr add "$ip/${mask:-24}" dev "$interface"
	fi
	for r in $router; do ip route replace default via "$r" dev "$interface" metric "${METRIC:-100}" && break; done
	for d in $dns; do echo "nameserver $d"; done > "/run/net/$interface.dns" ;;
*) exit 0 ;;
esac
# cables (eth…) come before Wi-Fi (wlan…) in the alphabet too
cat /run/net/*.dns > /run/resolv.conf.new 2> /dev/null
mv /run/resolv.conf.new /run/resolv.conf
