/* The air for the Bluetooth tests: everyone who connects to the socket gets a
 * chip of their own, and all of them hear each other. The work is done by the
 * emulator that BlueZ comes with. */
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <openssl/aes.h>
#include "src/shared/mainloop.h"
#include "emulator/server.h"

/* BlueZ has the kernel encrypt, which not every kernel does. */
struct bt_crypto { int unused; };

struct bt_crypto *bt_crypto_new(void)
{
	static struct bt_crypto one;
	return &one;
}

void bt_crypto_unref(struct bt_crypto *c)
{
}

bool bt_crypto_random_bytes(struct bt_crypto *c, void *buf, uint8_t size)
{
	return getrandom(buf, size, 0) == size;
}

bool bt_crypto_e(struct bt_crypto *c, const uint8_t key[16], const uint8_t in[16], uint8_t out[16])
{
	uint8_t k[16], i[16], o[16];
	AES_KEY a;
	int n;

	for (n = 0; n < 16; n++) {
		k[n] = key[15 - n];
		i[n] = in[15 - n];
	}
	AES_set_encrypt_key(k, 128, &a);
	AES_encrypt(i, o, &a);
	for (n = 0; n < 16; n++)
		out[n] = o[15 - n];
	return true;
}

bool bt_crypto_ah(struct bt_crypto *c, const uint8_t k[16], const uint8_t r[3], uint8_t hash[3])
{
	uint8_t in[16] = { r[0], r[1], r[2] }, out[16];

	bt_crypto_e(c, k, in, out);
	memcpy(hash, out, 3);
	return true;
}

int main(int argc, char *argv[])
{
	mainloop_init();
	if (argc < 2 || !server_open_unix(SERVER_TYPE_BREDRLE, argv[1]))
		return 1;
	return mainloop_run();
}
