// The DirectShow BaseClasses use legacy MSVC SAL annotations.
#define __STRSAFE__NO_INLINE
#include <tchar.h>
#include <bits/stdc++.h>
#include <windows.h>
#include <dshow.h>
#include <sal.h>

#ifndef AM_NOVTABLE
#define AM_NOVTABLE
#endif
#define __in
#define __in_opt
#define __out
#define __out_opt
#define __inout
#define __inout_opt
#define __deref_in
#define __deref_out
#define __deref_out_opt
#define __deref_inout_opt
#define __in_bcount_opt(x)
#define __out_range(x, y)
#define __deref_out_range(x, y)
#define __field_ecount_opt(x)
#define __success(x)
#define __control_entrypoint(x)

// Helpers from the Windows SDK amvideo.h that MinGW does not provide.
#define min(a, b) (((a) < (b)) ? (a) : (b))
#define max(a, b) (((a) > (b)) ? (a) : (b))
#define HEADER(info) (&((VIDEOINFOHEADER*)(info))->bmiHeader)
#define SIZE_PREHEADER (FIELD_OFFSET(VIDEOINFOHEADER, bmiHeader))
#define SIZE_VIDEOHEADER (sizeof(VIDEOINFOHEADER))
#define SIZE_MASKS (iMASK_COLORS * sizeof(DWORD))
#define PALETTISED(info) ((info)->bmiHeader.biBitCount <= iPALETTE)
#define TRUECOLOR(info) (&reinterpret_cast<const VIDEOINFO*>(info)->TrueColorInfo)
#define COLORS(info) (((VIDEOINFO*)(info))->bmiColors)
#define BITMASKS(info) (((VIDEOINFO*)(info))->dwBitMasks)
#define PALETTE_ENTRIES(info) (HEADER(info)->biClrUsed ? HEADER(info)->biClrUsed : (1u << HEADER(info)->biBitCount))
#define SIZE_PALETTE (iPALETTE_COLORS * sizeof(RGBQUAD))
#define DIBSIZE(bmi) ((((bmi).biWidth * (bmi).biBitCount + 31) & ~31) / 8 * std::abs((bmi).biHeight))

STDAPI_(DWORD) GetBitmapSize(const BITMAPINFOHEADER*);
STDAPI_(const GUID) GetBitmapSubtype(const BITMAPINFOHEADER*);
STDAPI_(LONG) GetBitmapFormatSize(const BITMAPINFOHEADER*);
STDAPI_(BOOL) ContainsPalette(const VIDEOINFOHEADER*);
STDAPI_(const RGBQUAD*) GetBitmapPalette(const VIDEOINFOHEADER*);
