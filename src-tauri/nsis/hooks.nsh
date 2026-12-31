; 速网 SuNet NSIS 安装/卸载前钩子
; 解决覆盖安装时提示「mihomo.exe 正在使用，无法覆盖安装」的问题：
;   仅停止当前安装目录 ($INSTDIR) 下的 SuNet.exe 与 mihomo.exe，
;   绝不误杀用户同时运行的其他代理软件（如 Clash Verge / Mihomo Party）的内核。

!macro _SuNetStopInstalledProcesses UNIQUE
  ; 1. 先尝试温和关闭 SuNet 主程序（触发退出清理与 Job Object 联动回收 mihomo.exe）
  nsExec::ExecToStack 'taskkill /IM SuNet.exe /T'
  Pop $0
  Pop $1
  Sleep 400

  ; 2. 通过 PowerShell 按绝对路径精确结束仍位于 $INSTDIR 目录中的 SuNet.exe / mihomo.exe
  nsExec::ExecToStack 'powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$d=([IO.Path]::GetFullPath(\"$INSTDIR\").TrimEnd([char]92))+[char]92; Get-CimInstance Win32_Process | Where-Object { ($$_.Name -eq \"SuNet.exe\" -or $$_.Name -eq \"mihomo.exe\") -and $$_.ExecutablePath -and [IO.Path]::GetFullPath($$_.ExecutablePath).StartsWith($$d, 5) } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }"'
  Pop $0
  Pop $1

  ; 3. 若安装包已运行过旧版，等待 mihomo.exe 文件句柄彻底释放（最多 3 秒）
  StrCpy $2 0
  _sunet_wait_loop_${UNIQUE}:
    IfFileExists "$INSTDIR\mihomo.exe" 0 _sunet_wait_done_${UNIQUE}
    ClearErrors
    FileOpen $3 "$INSTDIR\mihomo.exe" a
    IfErrors _sunet_still_locked_${UNIQUE}
    FileClose $3
    Goto _sunet_wait_done_${UNIQUE}
  _sunet_still_locked_${UNIQUE}:
    IntOp $2 $2 + 1
    IntCmp $2 15 _sunet_wait_done_${UNIQUE} _sunet_wait_sleep_${UNIQUE} _sunet_wait_done_${UNIQUE}
  _sunet_wait_sleep_${UNIQUE}:
    Sleep 200
    Goto _sunet_wait_loop_${UNIQUE}
  _sunet_wait_done_${UNIQUE}:
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro _SuNetStopInstalledProcesses pre
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro _SuNetStopInstalledProcesses un
!macroend
