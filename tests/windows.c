/* Programs for Windows, for the tests of Wine. What this one does depends on its name and on
 * what it is told. Built for 32 and 64 bits, see windows_programs() in run.py. */
#define COBJMACROS
#include <windows.h>
#include <d3d9.h>
#include <math.h>
#include <shlobj.h>
#include <stdio.h>

#define PLACE "C:\\Program Files\\Fox Editor"
#define MENU "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Fox Editor"
#define KEY "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Fox Editor"

#ifdef GONE
__declspec(dllimport) void gone(void);
#endif

static void note(const char *text)
{
	FILE *f = fopen("Z:\\home\\you\\Documents\\fox.txt", "a");
	fprintf(f, "%s\n", text);
	fclose(f);
}

/* Opens something with whatever is there for it. */
static void open_it(const char *what)
{
	char line[400];

	snprintf(line, sizeof(line), "%s %s", what, (INT_PTR)ShellExecuteA(0, "open", what, 0, 0, SW_SHOWNORMAL) > 32 ? "opened" : "did not open");
	note(line);
}

static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM a, LPARAM b)
{
	static HWND field;
	char line[300] = "pressed: ";
	POINT p = { 0, 0 };

	switch (m) {
	case WM_CREATE:
		field = CreateWindowA("EDIT", "", WS_CHILD | WS_VISIBLE | WS_BORDER | ES_AUTOHSCROLL, 20, 20, 140, 26, w, 0, 0, 0);
		CreateWindowA("BUTTON", "Press me", WS_CHILD | WS_VISIBLE, 20, 60, 140, 32, w, (HMENU)1, 0, 0);
		break;
	case WM_COMMAND:
		if (a != 1)
			break;
		GetWindowTextA(field, line + 9, 200);
		note(line);
		if (strchr(line + 9, '\\'))
			open_it(line + 9);
		break;
	case WM_WINDOWPOSCHANGED:
		ClientToScreen(w, &p);
		sprintf(line, "at %d,%d", (int)p.x, (int)p.y);
		note(line);
		break;
	case WM_PAINT: {
		PAINTSTRUCT p;
		HDC d = BeginPaint(w, &p);
		RECT r = { 200, 20, 380, 180 };
		HBRUSH red = CreateSolidBrush(RGB(200, 40, 20));
		FillRect(d, &r, red);
		DeleteObject(red);
		EndPaint(w, &p);
		return 0;
	}
	case WM_DESTROY:
		PostQuitMessage(3); /* nothing was wrong, it only says so */
	}
	return DefWindowProcA(w, m, a, b);
}

static void set(HKEY k, const char *name, const char *value)
{
	RegSetValueExA(k, name, 0, REG_SZ, (const BYTE *)value, strlen(value) + 1);
}

static void shortcut(const char *name, const char *words)
{
	IShellLinkA *l;
	IPersistFile *f;
	WCHAR at[300];

	CoCreateInstance(&CLSID_ShellLink, 0, CLSCTX_INPROC_SERVER, &IID_IShellLinkA, (void **)&l);
	IShellLinkA_SetPath(l, PLACE "\\fox.exe");
	IShellLinkA_SetArguments(l, words);
	IShellLinkA_SetWorkingDirectory(l, PLACE);
	IShellLinkA_SetDescription(l, "Writes letters");
	IShellLinkA_QueryInterface(l, &IID_IPersistFile, (void **)&f);
	MultiByteToWideChar(CP_ACP, 0, name, -1, at, 300);
	IPersistFile_Save(f, at, TRUE);
	IPersistFile_Release(f);
	IShellLinkA_Release(l);
}

static void install(const char *me)
{
	HKEY k;

	CoInitialize(0);
	CreateDirectoryA(PLACE, 0);
	CopyFileA(me, PLACE "\\fox.exe", FALSE);
	CreateDirectoryA(MENU, 0);
	shortcut(MENU "\\Fox Editor.lnk", "\"a letter\" /new");
	shortcut(MENU "\\Uninstall Fox Editor.lnk", "/remove");
	RegCreateKeyA(HKEY_LOCAL_MACHINE, KEY, &k);
	set(k, "DisplayName", "Fox Editor");
	set(k, "DisplayVersion", "7.1");
	set(k, "Publisher", "The Foxes");
	set(k, "UninstallString", "\"" PLACE "\\fox.exe\" /remove");
	RegCloseKey(k);
}

static void removal(void)
{
	DeleteFileA(MENU "\\Fox Editor.lnk");
	DeleteFileA(MENU "\\Uninstall Fox Editor.lnk");
	RemoveDirectoryA(MENU);
	RegDeleteKeyA(HKEY_LOCAL_MACHINE, KEY);
	/* a program cannot delete itself while it runs, so this is left to the next start */
	MoveFileExA(PLACE "\\fox.exe", 0, MOVEFILE_DELAY_UNTIL_REBOOT);
}

/* What a game does: a picture that is drawn with Direct3D again and again, and a tone. */
static int game(HWND w)
{
	IDirect3D9 *d = Direct3DCreate9(D3D_SDK_VERSION);
	D3DPRESENT_PARAMETERS p = { .Windowed = TRUE, .SwapEffect = D3DSWAPEFFECT_DISCARD, .hDeviceWindow = w };
	D3DADAPTER_IDENTIFIER9 who;
	IDirect3DDevice9 *v;
	WAVEFORMATEX f = { WAVE_FORMAT_PCM, 2, 44100, 44100 * 4, 4, 16 };
	WAVEHDR h = { .dwBufferLength = 44100 * 4 * 3 };
	short *s = malloc(h.dwBufferLength);
	HWAVEOUT o;
	char line[700];
	HRESULT r;
	MSG m;
	int n;

	for (n = 0; n < 44100 * 3; n++)
		s[2 * n] = s[2 * n + 1] = 12000 * sin(2 * 3.14159265 * 441 * n / 44100);
	h.lpData = (char *)s;
	if (!waveOutOpen(&o, WAVE_MAPPER, &f, 0, 0, 0)) {
		waveOutPrepareHeader(o, &h, sizeof(h));
		waveOutWrite(o, &h, sizeof(h));
	}
	if (!d || (r = IDirect3D9_CreateDevice(d, 0, D3DDEVTYPE_HAL, w, D3DCREATE_SOFTWARE_VERTEXPROCESSING, &p, &v))) {
		note("no Direct3D");
		return 1;
	}
	IDirect3D9_GetAdapterIdentifier(d, 0, 0, &who);
	snprintf(line, sizeof(line), "drawn by %s", who.Description);
	note(line);
	for (n = 0;; n++) {
		while (PeekMessage(&m, 0, 0, 0, PM_REMOVE)) {
			if (m.message == WM_QUIT)
				return 0;
			DispatchMessage(&m);
		}
		IDirect3DDevice9_Clear(v, 0, 0, D3DCLEAR_TARGET, 0xFF336699, 1, 0);
		r = IDirect3DDevice9_Present(v, 0, 0, 0, 0);
		if (n == 20)
			note("20 pictures");
		Sleep(20);
	}
}

int WINAPI WinMain(HINSTANCE i, HINSTANCE before, LPSTR words, int show)
{
	char me[MAX_PATH], line[400];
	HWND w;
	WNDCLASSA k = { .lpfnWndProc = proc, .hInstance = i, .lpszClassName = "Fox", .hbrBackground = GetSysColorBrush(COLOR_BTNFACE) };
	MSG m;

	GetModuleFileNameA(0, me, sizeof(me));
	GetCurrentDirectoryA(200, line);
	snprintf(line + strlen(line), 200, " %s", words);
	note(line);
	if (strstr(me, "setup.exe"))
		return install(me), 0;
	if (strstr(words, "/remove"))
		return removal(), 0;
	if (strstr(me, "crash.exe"))
		*(volatile int *)16 = 1;
#ifdef GONE
	gone();
#endif
	RegisterClassA(&k);
	w = CreateWindowA("Fox", sizeof(void *) == 8 ? "Fox 64" : "Fox 32", WS_OVERLAPPEDWINDOW | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT, 420, 240, 0, 0, i, 0);
	if (strstr(me, "game.exe"))
		return game(w);
	while (GetMessage(&m, 0, 0, 0) > 0) {
		TranslateMessage(&m);
		DispatchMessage(&m);
	}
	return m.wParam;
}
