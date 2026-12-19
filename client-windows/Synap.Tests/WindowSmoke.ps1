# Run after dotnet build on a Windows desktop with an interactive user session.
using namespace System.Windows.Automation
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$exe = (Resolve-Path "$PSScriptRoot/../Synap.Desktop/bin/Debug/net10.0-windows10.0.19041.0/win-x64/Synap.exe").Path
$profileDir = [IO.Directory]::CreateTempSubdirectory('SynapWindow-').FullName
$oldProfile = $env:SYNAP_WINDOWS_PROFILE
$oldVault = $env:SYNAP_WINDOWS_VAULT

function Wait-SynapElement([string]$class, [string]$name = '', [string]$id = '') {
    $timeout = [DateTime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 100
        $app.Refresh()
        if ($app.HasExited) { throw "Synap exited with code $($app.ExitCode)" }
        if ($app.MainWindowHandle -eq [IntPtr]::Zero) { continue }
        $root = [AutomationElement]::FromHandle($app.MainWindowHandle)
        $controls = $root.FindAll([TreeScope]::Descendants, [Condition]::TrueCondition)
        foreach ($control in $controls) {
            $state = $control.Current
            if ($state.ClassName -eq $class -and (!$name -or $state.Name -eq $name) -and
                (!$id -or $state.AutomationId -eq $id) -and $state.IsEnabled) { return $control }
        }
    } while ([DateTime]::UtcNow -lt $timeout)
    throw "Missing control $class / $name / $id"
}

function Invoke-SynapButton([string]$name) {
    $button = Wait-SynapElement Button $name
    $button.GetCurrentPattern([InvokePattern]::Pattern).Invoke()
    # The outgoing page remains in the UI Automation tree during the Frame transition.
    if ($name -eq '返回') { Start-Sleep -Milliseconds 500 }
}

function Open-SynapEntry([string]$title) {
    $row = Wait-SynapElement ListViewItem $title
    $row.GetCurrentPattern([InvokePattern]::Pattern).Invoke()
}

function Toggle-SynapTodo([string]$title) {
    $box = Wait-SynapElement CheckBox $title
    $box.GetCurrentPattern([TogglePattern]::Pattern).Toggle()
}

function Select-SynapPage([string]$name) {
    $item = Wait-SynapElement Microsoft.UI.Xaml.Controls.NavigationViewItem $name
    $item.GetCurrentPattern([SelectionItemPattern]::Pattern).Select()
    Start-Sleep -Milliseconds 500
}

function Select-GuideItem([string]$class, [string]$name) {
    # Reacquire the item if a WinUI layout pass invalidated its automation peer.
    for ($attempt = 0; $attempt -lt 3; $attempt++) {
        $item = Wait-SynapElement $class $name
        try {
            $item.GetCurrentPattern([SelectionItemPattern]::Pattern).Select()
            break
        } catch {
            if ($app.HasExited -or $attempt -eq 2) { throw }
            Start-Sleep -Milliseconds 300
        }
    }
    # The dismissing popup can briefly expose a duplicate automation subtree.
    if ($class -eq 'ComboBoxItem') { Start-Sleep -Milliseconds 450 }
}

function Test-ControlSamples {
    Select-GuideItem ListViewItem '密度与八个槽位'
    $density = Wait-SynapElement ComboBox '布局示意密度'
    $null = Wait-SynapElement TextBlock 'figures'
    $density.GetCurrentPattern([ExpandCollapsePattern]::Pattern).Expand()
    Select-GuideItem ComboBoxItem 'chip'
    $null = Wait-SynapElement TextBlock 'lead'
    $chapters = [ordered]@{
        '横排、纵排和分区' = 'col','row','section'
        '集合和嵌套' = 'container','container','embed'
        '文字、徽标与标签' = 'text','markdown','badge','tag_list'
        '指标、图表和媒体' = 'metric','progress','bar_chart','sparkline','media'
        '数据与表达式' = 'text','when'
        '条件与重复' = 'when','switch','each'
        '打开、写入和创建' = 'when','button','button'
        '按钮、开关与选择' = 'button','toggle','stars','select'
    }
    foreach ($chapter in $chapters.Keys) {
        Select-GuideItem ListViewItem $chapter
        foreach ($kind in $chapters[$chapter]) {
            $null = Wait-SynapElement TextBlock '' "Sample.$kind"
        }
        $root = [AutomationElement]::FromHandle($app.MainWindowHandle)
        $samples = $root.FindAll([TreeScope]::Descendants, [Condition]::TrueCondition) |
            Where-Object { $_.Current.AutomationId -like 'Sample.*' }
        if ($samples.Count -ne $chapters[$chapter].Count) { throw "Incomplete preview set for $chapter" }
    }
    $kindPicker = Wait-SynapElement ComboBox '预览 kind'
    $kindPicker.GetCurrentPattern([ExpandCollapsePattern]::Pattern).Expand()
    Select-GuideItem ComboBoxItem 'primary'
    Invoke-SynapButton '查看 Lua 代码'
    $source = Wait-SynapElement TextBlock '' Source
    if (!$source.Current.Name.Contains('kind = "primary"')) { throw 'Button source did not follow preview' }
    $toggle = Wait-SynapElement ToggleSwitch '完成'
    $toggle.GetCurrentPattern([TogglePattern]::Pattern).Toggle()
    $null = Wait-SynapElement TextBlock '已完成' Feedback
    $null = Wait-SynapElement ComboBox '阅读状态'
}

function Test-SynapGuide {
    Select-SynapPage '文档'
    $null = Wait-SynapElement TextBlock '写下第一条笔记'
    Select-GuideItem Microsoft.UI.Xaml.Controls.SelectorBarItem '插件开发'
    Select-GuideItem ListViewItem '待办视图示例'
    $preview = Wait-SynapElement ToggleSwitch '预览待办开关'
    $preview.GetCurrentPattern([TogglePattern]::Pattern).Toggle()
    $null = Wait-SynapElement TextBlock '已完成' Message
    $density = Wait-SynapElement ComboBox '预览密度'
    $density.GetCurrentPattern([ExpandCollapsePattern]::Pattern).Expand()
    Select-GuideItem ComboBoxItem 'row'
    $null = Wait-SynapElement Button '复制代码'
    $null = Wait-SynapElement AutoSuggestBox '搜索文档'
    $search = (Wait-SynapElement TextBox '' TextBox).GetCurrentPattern([ValuePattern]::Pattern)
    $search.SetValue('ui.sparkline')
    $null = Wait-SynapElement TextBlock 'ui.sparkline · 趋势线'
    $search.SetValue('no_such_component_xyz')
    $null = Wait-SynapElement TextBlock '未找到相关文档'
    $search.SetValue('')
    $null = Wait-SynapElement ListViewItem '从哪里开始'
    Select-GuideItem Microsoft.UI.Xaml.Controls.SelectorBarItem '控件与布局'
    Select-GuideItem ListViewItem 'Windows 支持范围'
    $null = Wait-SynapElement TextBlock '当前 WinUI 3 映射'
    Test-ControlSamples
    Invoke-SynapButton '返回'
    $null = Wait-SynapElement TextBox '搜索笔记'
}

function Expand-SynapSection([string]$id) {
    $item = Wait-SynapElement Microsoft.UI.Xaml.Controls.Expander '' $id
    $item.GetCurrentPattern([ExpandCollapsePattern]::Pattern).Expand()
}

function Read-SynapStatus([string]$expectedState) {
    Select-SynapPage '设置'
    $null = Wait-SynapElement TextBlock $expectedState VaultState
    $null = Wait-SynapElement TextBlock $env:SYNAP_WINDOWS_VAULT Folder
    Invoke-SynapButton '刷新资料库状态'
    $null = Wait-SynapElement Button '刷新资料库状态'
    Expand-SynapSection VaultDetails
    $null = Wait-SynapElement TextBlock '0' Issues
    $rootHash = (Wait-SynapElement TextBlock '' RootHash).Current.Name
    if ($rootHash -notmatch '^[0-9a-f]{64}$') { throw 'Missing Rust main root hash' }
    Expand-SynapSection CatalogDetails
    $null = Wait-SynapElement TextBlock 'synap.workspace'
    $null = Wait-SynapElement TextBlock 'std/record@1'
    $null = Wait-SynapElement TextBlock 'synap.workspace/todo@1'
    return $rootHash
}

function Close-SynapWindow {
    if ($app -and !$app.HasExited) {
        $app.Refresh()
        if (!$app.CloseMainWindow() -or !$app.WaitForExit(5000)) { throw 'Test window did not close' }
    }
}

$app = $null
try {
    $env:SYNAP_WINDOWS_PROFILE = $profileDir
    $env:SYNAP_WINDOWS_VAULT = Join-Path $profileDir 'Vault'
    $app = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
    $null = Wait-SynapElement ReunionWindowingCaptionControls
    $summary = (Wait-SynapElement TextBlock '' VaultSummary).Current.Name
    if ($summary -notmatch 'Rust v\d+\.\d+\.\d+') { throw 'Missing engine version on start page' }
    $initial = Read-SynapStatus 'Synap · 本次启动新建'
    Test-SynapGuide
    if ((Read-SynapStatus 'Synap · 本次启动新建') -ne $initial) { throw 'Guide preview wrote to the vault' }
    Invoke-SynapButton '返回'
    Invoke-SynapButton '记一条'
    $editor = Wait-SynapElement TextBox '写下你的想法…'
    $editor.GetCurrentPattern([ValuePattern]::Pattern).SetValue("Synap 窗口测试`r第二行")
    Invoke-SynapButton '保存'
    $null = Wait-SynapElement TextBlock '第二行'
    Select-SynapPage '待办'
    $null = Wait-SynapElement TextBlock '暂无待办'
    $search = Wait-SynapElement TextBox '搜索笔记'
    $search.GetCurrentPattern([ValuePattern]::Pattern).SetValue('Synap')
    $null = Wait-SynapElement TextBlock '搜索结果'
    $null = Wait-SynapElement TextBlock '第二行'
    $written = Read-SynapStatus 'Synap · 本次启动新建'
    if ($initial -eq $written) { throw 'Saving did not change the root' }
    Invoke-SynapButton '返回'
    $null = Wait-SynapElement TextBlock '暂无待办'
    Close-SynapWindow
    $app = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
    $null = Wait-SynapElement TextBlock 'Synap 窗口测试'
    $null = Wait-SynapElement TextBlock '第二行'
    $restored = Read-SynapStatus 'Synap · 已打开已有资料库'
    if ($restored -ne $written) { throw 'Different root on restart' }
    Invoke-SynapButton '返回'
    Open-SynapEntry 'Synap 窗口测试'
    $body = (Wait-SynapElement TextBox '笔记正文').GetCurrentPattern([ValuePattern]::Pattern)
    if (!$body.Current.Value.Contains('第二行')) { throw 'Missing text in editor' }
    $body.SetValue('编辑后保留')
    Invoke-SynapButton '删除'
    $null = Wait-SynapElement Button '确认删除'
    Invoke-SynapButton '取消'
    $body = (Wait-SynapElement TextBox '笔记正文').GetCurrentPattern([ValuePattern]::Pattern)
    if ($body.Current.Value -ne '编辑后保留') { throw 'Cancelling deletion discarded an edit' }
    Invoke-SynapButton '保存'
    $null = Wait-SynapElement ListViewItem '编辑后保留'
    Select-SynapPage '待办'
    Invoke-SynapButton '新建待办'
    $editor = Wait-SynapElement TextBox '待办名称'
    $editor.GetCurrentPattern([ValuePattern]::Pattern).SetValue('测试勾选')
    Invoke-SynapButton '保存'
    Toggle-SynapTodo '测试勾选'
    $null = Wait-SynapElement TextBlock '暂无待办'
    Select-SynapPage '最近'
    Toggle-SynapTodo '测试勾选'
    Select-SynapPage '待办'
    Open-SynapEntry '测试勾选'
    Invoke-SynapButton '删除'
    Invoke-SynapButton '确认删除'
    $null = Wait-SynapElement TextBlock '暂无待办'
    Select-SynapPage '最近'
    Open-SynapEntry '编辑后保留'
    Invoke-SynapButton '删除'
    Invoke-SynapButton '确认删除'
    $null = Wait-SynapElement TextBlock '这里还没有记录'
    Close-SynapWindow

    # Install the exact example shipped in the guide, only in this test vault.
    $guide = Get-Content "$PSScriptRoot/../Synap.Desktop/Guide/Plugins.md" -Raw -Encoding UTF8
    $source = $guide.Split('```lua')[1].Split('```')[0].Trim()
    $plugins = New-Item -ItemType Directory -Path "$env:SYNAP_WINDOWS_VAULT/plugins" -Force
    [IO.File]::WriteAllText((Join-Path $plugins.FullName 'task_view.lua'), $source)
    $notes = $guide.Split('```lua')[2].Split('```')[0].Trim()
    [IO.File]::WriteAllText((Join-Path $plugins.FullName 'note_list.lua'), $notes)
    $app = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
    Invoke-SynapButton '记一条'
    $editor = Wait-SynapElement TextBox '写下你的想法…'
    $editor.GetCurrentPattern([ValuePattern]::Pattern).SetValue('标题视图验证')
    Invoke-SynapButton '保存'
    $null = Wait-SynapElement TextBlock '笔记'
    $null = Wait-SynapElement TextBlock '标题视图验证'
    Select-SynapPage '待办'
    Invoke-SynapButton '新建待办'
    $editor = Wait-SynapElement TextBox '待办名称'
    $editor.GetCurrentPattern([ValuePattern]::Pattern).SetValue('示例视图')
    Invoke-SynapButton '保存'
    $toggle = Wait-SynapElement ToggleSwitch '示例视图'
    $toggle.GetCurrentPattern([TogglePattern]::Pattern).Toggle()
    $null = Wait-SynapElement TextBlock '暂无待办'
    Select-SynapPage '文档'
    $null = Wait-SynapElement TextBlock '写下第一条笔记'
    Write-Output "$summary / $restored"
    Write-Output 'WinUI window test passed'
}
finally {
    $env:SYNAP_WINDOWS_PROFILE = $oldProfile
    $env:SYNAP_WINDOWS_VAULT = $oldVault
    Close-SynapWindow
    $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')
    if ((Split-Path $profileDir -Parent) -eq $tempRoot -and (Split-Path $profileDir -Leaf) -like 'SynapWindow-*') {
        Remove-Item -LiteralPath $profileDir -Recurse -Force
    }
}
