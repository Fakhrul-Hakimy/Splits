; Splits Windows NSIS Installer Hooks
; Author: fakhrulhakimy | License: MIT
; Automatically registers the Splits Native Messaging Host for Brave, Microsoft Edge, Google Chrome, and Opera / Opera GX.

!macro NSIS_HOOK_POSTINSTALL
  ; Write Native Messaging Host manifest JSON next to splits-nmh.exe
  ; Escape backslashes in $INSTDIR for JSON
  Push $INSTDIR
  Push "\"
  Push "\\"
  Call StrRep
  Pop $R0

  FileOpen $0 "$INSTDIR\com.fakhrulhakimy.splits.json" w
  FileWrite $0 '{$\r$\n'
  FileWrite $0 '  "name": "com.fakhrulhakimy.splits",$\r$\n'
  FileWrite $0 '  "description": "Splits Download Manager Native Messaging Host by fakhrulhakimy",$\r$\n'
  FileWrite $0 '  "path": "$R0\\splits-nmh.exe",$\r$\n'
  FileWrite $0 '  "type": "stdio",$\r$\n'
  FileWrite $0 '  "allowed_origins": [$\r$\n'
  FileWrite $0 '    "chrome-extension://jbmkofgcmeghpccipeiondbmipnjdlmf/"$\r$\n'
  FileWrite $0 '  ]$\r$\n'
  FileWrite $0 '}$\r$\n'
  FileClose $0

  ; Register Native Messaging Host for Google Chrome, Microsoft Edge, Brave Browser, and Opera / Opera GX
  WriteRegStr HKCU "Software\Google\Chrome\NativeMessagingHosts\com.fakhrulhakimy.splits" "" "$INSTDIR\com.fakhrulhakimy.splits.json"
  WriteRegStr HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.fakhrulhakimy.splits" "" "$INSTDIR\com.fakhrulhakimy.splits.json"
  WriteRegStr HKCU "Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.fakhrulhakimy.splits" "" "$INSTDIR\com.fakhrulhakimy.splits.json"
  WriteRegStr HKCU "Software\Opera Software\NativeMessagingHosts\com.fakhrulhakimy.splits" "" "$INSTDIR\com.fakhrulhakimy.splits.json"

  ; Automatically sync bundled extension into %LOCALAPPDATA%\Splits\extension on every install/upgrade
  CreateDirectory "$LOCALAPPDATA\Splits\extension"
  CopyFiles /SILENT "$INSTDIR\extension\*.*" "$LOCALAPPDATA\Splits\extension"

  ; Start Splits automatically when Windows boots (minimized to system tray)
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Splits" '"$INSTDIR\Splits.exe" --minimized'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Splits"
  DeleteRegKey HKCU "Software\Google\Chrome\NativeMessagingHosts\com.fakhrulhakimy.splits"
  DeleteRegKey HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.fakhrulhakimy.splits"
  DeleteRegKey HKCU "Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.fakhrulhakimy.splits"
  DeleteRegKey HKCU "Software\Opera Software\NativeMessagingHosts\com.fakhrulhakimy.splits"
  Delete "$INSTDIR\com.fakhrulhakimy.splits.json"
!macroend

; Helper: StrRep (replace substring)
Function StrRep
  Exch $R4 ; replacement
  Exch 1
  Exch $R3 ; search
  Exch 2
  Exch $R1 ; input
  Push $R2
  Push $R5
  Push $R6
  Push $R7
  Push $R8
  StrCpy $R5 ""
  StrLen $R6 $R3
  StrLen $R7 $R1
  StrCpy $R8 0
  loop:
    StrCpy $R2 $R1 $R6 $R8
    StrCmp $R2 $R3 found
    StrCpy $R2 $R1 1 $R8
    StrCpy $R5 "$R5$R2"
    IntOp $R8 $R8 + 1
    IntCmp $R8 $R7 done loop done
  found:
    StrCpy $R5 "$R5$R4"
    IntOp $R8 $R8 + $R6
    IntCmp $R8 $R7 done loop done
  done:
    StrCpy $R1 $R5
  Pop $R8
  Pop $R7
  Pop $R6
  Pop $R5
  Pop $R2
  Pop $R3
  Pop $R4
  Exch $R1
FunctionEnd
