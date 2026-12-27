#!/bin/sh
# udhcpc calls this when the network hands out or takes back an address, and
# the steward when a network is gone. METRIC: the lower one of two ways wins.
mkdir -p /run/net
case "$1" in
deconfig)
	ip addr flush dev "$interface"
	rm -f "/run/net/$interface.dns" "/run/net/$interface.phone" ;;
bound|renew)
	# the same address again must not cut anyone off
	if ! ip addr show dev "$interface" | grep -q "inet $ip/${mask:-24} "; then
		ip addr flush dev "$interface"
		ip addr add "$ip/${mask:-24}" dev "$interface"
	fi
	for r in $router; do ip route replace default via "$r" dev "$interface" metric "${METRIC:-100}" && break; done
	for d in $dns; do echo "nameserver $d"; done > "/run/net/$interface.dns"
	# Does it come from a phone? Android says so (this is ANDROID_METERED),
	# iPhones always use the same address, and some are plugged in.
	rm -f "/run/net/$interface.phone"
	how=$(readlink "/sys/class/net/$interface/device/driver")
	case "${router%% *} $opt43 ${how##*/}" in
	"172.20.10.1 "* | *" "*414e44524f49445f4d455445524544* | *" ipheth" | *" rndis_host") : > "/run/net/$interface.phone" ;;
	esac ;;
*) exit 0 ;;
esac
# cables (eth…) come before Wi-Fi (wlan…) in the alphabet too
cat /run/net/*.dns > /run/resolv.conf.new 2> /dev/null
mv /run/resolv.conf.new /run/resolv.conf
