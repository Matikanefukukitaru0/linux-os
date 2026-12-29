/* The one Windows program that Candor adds to Wine. It runs for as long as Wine does.
 *
 * Wine's desktop only stays while somebody uses it, and ends a moment after the last
 * program. This one uses it, so that the next program finds it ready.
 *
 * It also tells what is installed, right away and whenever that changes: one line for each
 * program with its key, name, version and maker, and after the last one a line with a dot.
 * userland/crates/apps/src/wine.rs listens.
 *
 * With words behind its name it is what Wine starts when a program crashes. Wine's own
 * would write down pages for those who know the program from inside. Candor only needs the
 * line that Wine says before that, so this ends at once. */
#include <windows.h>

#define COUNT(a) (int)(sizeof(a) / sizeof((a)[0]))
#define LIST L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall"

static const struct {
	HKEY root;
	REGSAM view;
} places[] = {
	{ HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY },
	{ HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY },
	{ HKEY_CURRENT_USER, 0 },
};
static HKEY keys[COUNT(places)];
static HANDLE events[COUNT(places)];

static void say(const char *s, DWORD n)
{
	WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, n, &n, 0);
}

static void tell(const WCHAR *s, char end)
{
	static char out[1024];
	int i, n = WideCharToMultiByte(CP_UTF8, 0, s, -1, out, sizeof(out), 0, 0);

	n = n ? n - 1 : 0;
	for (i = 0; i < n; i++)
		if ((unsigned char)out[i] < ' ')
			out[i] = ' ';
	out[n] = end;
	say(out, n + 1);
}

/* What it says under this name, or nothing. */
static const WCHAR *value(HKEY k, const WCHAR *name)
{
	static WCHAR text[256];
	DWORD size = sizeof(text);
	LSTATUS r = RegGetValueW(k, 0, name, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, 0, text, &size);

	if (r != ERROR_SUCCESS && r != ERROR_MORE_DATA)
		text[0] = 0;
	text[COUNT(text) - 1] = 0;
	return text;
}

static void list(HKEY all)
{
	static WCHAR key[256];
	DWORD i, n, part, size;
	HKEY k;

	for (i = 0; n = COUNT(key), RegEnumKeyExW(all, i, key, &n, 0, 0, 0, 0) == ERROR_SUCCESS; i++) {
		if (RegOpenKeyExW(all, key, 0, KEY_READ, &k) != ERROR_SUCCESS)
			continue;
		size = sizeof(part);
		if (RegGetValueW(k, 0, L"SystemComponent", RRF_RT_REG_DWORD, 0, &part, &size) != ERROR_SUCCESS)
			part = 0;
		/* those that are parts of others say so, and what cannot be removed is of no use here;
		 * what Candor itself has got for .NET belongs to Wine */
		if (!part && !*value(k, L"ParentKeyName") && lstrcmpW(value(k, L"Publisher"), L"The Wine Project") && *value(k, L"UninstallString") && *value(k, L"DisplayName")) {
			tell(key, '\t');
			tell(value(k, L"DisplayName"), '\t');
			tell(value(k, L"DisplayVersion"), '\t');
			tell(value(k, L"Publisher"), '\n');
		}
		RegCloseKey(k);
	}
}

static void watch(int i)
{
	RegNotifyChangeKeyValue(keys[i], TRUE, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, events[i], TRUE);
}

void start(void)
{
	const char *c = GetCommandLineA();
	const int all = COUNT(places);
	DWORD r;
	MSG m;
	int i;

	while (*c)
		c++;
	if (c[-1] != 'e' && c[-1] != '"')
		ExitProcess(0);
	/* whoever has a window has a desktop, even if nobody ever sees it */
	CreateWindowExA(0, "STATIC", 0, WS_POPUP, 0, 0, 1, 1, 0, 0, 0, 0);
	for (i = 0; i < all; i++) {
		RegCreateKeyExW(places[i].root, LIST, 0, 0, 0, KEY_READ | places[i].view, 0, &keys[i], 0);
		events[i] = CreateEventW(0, FALSE, FALSE, 0);
		watch(i);
	}
	for (;;) {
		for (i = 0; i < all; i++)
			list(keys[i]);
		say(".\n", 2);
		while ((r = MsgWaitForMultipleObjects(all, events, FALSE, INFINITE, QS_ALLINPUT)) == WAIT_OBJECT_0 + all)
			while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE)) {
				if (m.message == WM_QUIT)
					ExitProcess(0);
				DispatchMessageA(&m);
			}
		if (r > WAIT_OBJECT_0 + all)
			ExitProcess(1);
		/* before looking, so that nothing is missed; and there is seldom only one change */
		watch(r - WAIT_OBJECT_0);
		Sleep(200);
	}
}
