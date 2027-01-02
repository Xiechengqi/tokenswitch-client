# Manual UI Checklist

This checklist is the manual UI acceptance gate for tokenswitch-client.
Do not replace it with Playwright, Cypress, Puppeteer, Selenium, browser screenshot
scripts, or automated click flows.

## Scope

- Validate the Web UI against Server product requirements, Server APIs, and `assets/contract/web-runtime-contract.json`.
- Retained pages: Services, Shares, Usage, Settings/Auth/Router/Backup, Accounts/OAuth/quota.
- Excluded from server (must not appear): Universal Providers, import-current-CLI-config, skills, MCP, OpenClaw workspace/tools/agents, Hermes, OMO, Tauri shell, updater, deeplink, Claude Desktop profile writing, WebDAV/S3 sync, speedtest, local CLI session parsing, `codex_responses_ws`.

## Viewports

Run the checks manually at:

- Wide viewport: 1366x768 or wider.
- Narrow width: around 390px wide.

## Global

- [ ] 在 390 和 1360 像素宽度下，分别用四种语言和浅色、深色主题检查操作失败提示。长英文原文应截短并换行，HTML、密钥、授权码和登录参数不得出现在页面、弹条或报错详情中。断网后提示检查网络，主动取消请求不提示断网。
- [ ] 添加 Claude 账号时粘贴上次登录的授权码。确认返回 400，输入框下提示改用本次授权码，无需关闭表单即可重新粘贴。换绑归属邮箱时，验证码错误和次数耗尽仍在弹窗内显示。
- [ ] 对缺少订阅身份、账号已变更或账号已不存在的服务点「连接」。确认所有者只在卡片上看到原因，不重复弹条。「设置账号」打开对应服务的账号区，上方显示同一句原因。原账号重新登录后若绑定仍有效，直接重试连接。换了账号或身份版本时，重新选择并保存。连接成功后旧提示消失。
- [ ] 检查重复地址前缀、无效前缀、两个窗口修改同一服务和无效账号文件的提示。版本冲突时先复制输入内容再重新打开编辑。保存时断网应保留草稿，按是否读到最新配置给出不同提示，仅在有 HTTP 错误状态时附上状态码。若收到订阅身份冲突，显示占用服务名，名称不可用时省略，不显示身份指纹。

- Shell renders without blank first screen after setup/login state is known.
- Navigation labels do not wrap into unreadable text or overlap icons.
- Topbar actions remain clickable and do not cover page content.
- [ ] 在 1360、768、390 和 320 像素宽度下切换简体中文、繁体中文、英文和日文。无需悬停即可依次看到「账号、分享、使用统计、终端、设置」的图标与文字，名称完整，页面不横向滚动。账号用人物图标，使用统计用柱状图标。按 Tab 核对焦点顺序与画面一致，读屏名称与文字一致。
- [ ] 768 像素及以上时，导航与标志、刷新、添加服务同一行，添加按钮有文字。窄屏时，刷新和添加只显示图标，读屏能区分两项。导航单独占第二行，各项等宽，图标在上，文字在下，触控高度至少 44 像素。滚动后只有这两行固定，总高不超过 120 像素。筛选条随列表滚动，键盘焦点不被遮挡。
- [ ] 分别用禁用终端的所有者和租客工作区核对四个入口均匀排列，仍能打开使用统计。有终端权限时，打开、最小化和关闭终端，核对按钮高亮与按下状态。
- Tables scroll horizontally when needed instead of overflowing the viewport.
- Buttons and inputs keep stable dimensions while loading or changing state.
- Input and textarea placeholder text stays visibly lighter than entered values in both themes.
- [ ] 分别在浅色、深色模式下核对首页的登录失效、检测失败、待检测、筛选数字和通知链接，编辑页的账号数量、诊断和额度时间，以及分享、使用统计、设置里的未选中标签、状态、图例、悬浮提示和升级日志。用实际叠色后的背景测量，小字对比度至少 4.5∶1，大字和传达状态的图标、圆点、额度条至少 3∶1。
- [ ] 选中的标签有蓝底，未选中的标签无需悬停即可读。删除确认按钮的文字在常态和悬停时均达到 4.5∶1。蓝色主按钮、橙色添加按钮和禁用态保留原样。切换主题后在 390 和 320 像素宽度下复查文字、按钮和弹窗没有新增溢出。
- No server-only hidden/excluded feature is visible.
- No browser console or network error is ignored during manual inspection.

## 隧道流量和前台恢复

- [ ] 用 16 个分享、13 个服务通过公开地址打开首页，按浏览器实际接收字节检查首次接口合计不超过 70 KB。静置一小时，首页不超过 6 MB，全部收起的分享页不超过 8 MB，使用统计和连接窗口分别不超过 10 MB。
- [ ] 分享页收起时 40 秒内至多 25 个请求，增加分享数不增加请求数。核对最近使用、空记录和最近失败摘要，展开后检查翻页，收起后停止单条日志请求。切换租客确认查不到其他工作区分享。
- [ ] 隐藏标签页 60 秒，分享列表、状态、Client 连接、健康和请求日志均无新请求。恢复前台 2 秒内更新。连接窗口切到终端发请求再切回，检查结果、换供应商和重新检测。
- [ ] 清空缓存后中文首次打开只加载中文和英文。核对四语切换、服务器偏好覆盖浏览器语言、Router 嵌入和断网切换均无键名或白屏。密钥、下载、模型流式与非流式响应保留原编码和内容。

## 浏览器返回、前进和刷新

- [ ] 在 390 和 1360 像素宽度下，从另一个网页进入独立 Client。分别打开账号、分享、使用统计、设置、添加与编辑服务。用浏览器返回、手机侧滑或系统返回键回到来源页，检查焦点和滚动位置。前进应重新打开。再用关闭、取消或 Esc 连续开关五次，按一次返回应回到进入 Client 之前的网页。
- [ ] 刷新或复制链接到新窗口，核对 `?view=auth|shares|usage|settings`、设置的 `tab=general|connection|backup|advanced` 和 `section=service-alerts|server-storage`。旧链接 `tab=share` 打开「连接」，页面写入 `tab=connection`。分栏切换不增加返回次数。`?editBundle=<编号>` 只打开当前工作区的可见服务，无效编号回首页。`?add=1` 刷新后打开空表单。地址、历史状态和浏览器存储不应新增密钥、邮箱、搜索词或草稿内容。
- [ ] 从首页失败记录进使用统计，筛选后点「打开服务」，返回时检查统计筛选。再检查分享进入设置、账号进入编辑、首页进入异常通知设置、诊断和连接弹窗。打开更多菜单、删除确认或邀请弹窗后返回，不应离站或触发确认。
- [ ] 修改服务或高级设置后返回，选择继续编辑，原值仍在。再次返回并放弃才关闭。保存进行中返回，检查保存结果只处理一次。登录失效后重新登录，核对当前页与返回行为。
- [ ] 在 Router 的 Client 所有者、租客和终端 iframe 中核对登录、切换和关闭，Client 不向宿主追加历史记录。保留 `routerOrigin` 和 `embed=1`，租客首次配置的 `add=1` 仅在空工作区打开一次。

## Services

- [ ] 分别添加、编辑官方账号、API Key 和自定义服务。连接栏首项为「名称」，只有自定义服务可修改网址。输入时标题同步变化，改名后仍看得出品牌。检查重选供应商会更新默认名并保留手填名。已有「Kimi 会员」只改备注，刷新后仍叫「Kimi 会员」。
- [ ] 新建和复制时检查同名自动编号，从 2 起补首个空号。手动重名提示但允许保存。全空格时定位名称。输入限 60 个字符，旧长名可原样保存。四语、390 像素和深浅主题下，长名截断，卡片和按钮不溢出。
- [ ] 账号失效、模型目录不可用时仅改名。确认首页、分享、账号、诊断、通知和历史用量的筛选、按服务、失败原因、请求列表及详情立即显示新名。删除服务后历史请求显示原记录中的服务名。确认名称下方的提示同时适用于免费分享和付费分享。租客只见自己工作区的名称，表单不显示名称可见范围提示。
- [ ] 改名后不发新请求，核对「分享和用户」、分享筛选、被拦下的用户、请求列表和详情中的分享名与分享卡片一致。分享还在但服务已删除时显示分享自己的名称，分享已删除时显示日志里的分享名。确认分享保存的名称和发给 Router 的 `shareName` 不变。
- [ ] 核对预设服务分享、请求日志、模型列表、健康及额度刷新结果中的对外名为品牌，自定义服务为用户填写的名字。改名不触发检测，运行时和健康指纹、绑定、额度、授权及地址不变。
- New Custom Bundles default to `Custom` and a neutral sliders icon in both the Family picker and editor. Enabled Apps and authentication defaults come from the Registry. Missing Custom icons use the neutral display fallback; existing explicit names and icons are preserved.
- Neither Custom creation nor editing exposes a Quick preset control, including in advanced settings. Configure enabled APIs, upstream protocol, authentication and model settings in their dedicated fields. No template action silently disables other APIs or changes which ones share model settings. Existing Anthropic Bearer relays keep their names, icons, enabled APIs, bindings, stored credentials and model settings when opened or saved with an unrelated edit. Bearer authentication remains explicitly configurable in advanced compatibility settings; retained Registry recipes are compatibility/coverage evidence, not UI actions.
- A new Custom Provider asks once for an address and API Key, then lets the operator tick the interfaces to open. Each interface row shows the URL it will call. All interfaces send the Key as a Bearer token so that one Share can serve them; a lone interface returns to its native protocol and authentication. An interface can use its own address, Key, protocol or authentication from its row. Interfaces that cannot share one address show an inline warning with a repair action where one exists. Ticking another interface on a saved Provider asks for the Key again. Advanced compatibility starts collapsed; selecting another protocol updates recommended authentication from the Registry, independent of the client App. Only Driver-supported combinations appear in advanced settings, and URL-parameter authentication carries a key-exposure warning.
- Existing Custom Bearer relays keep their stored authentication when opened, when advanced settings are expanded, and when unrelated fields are saved. Choosing protocol recommendations is explicit and any actual binding change still requires the rebind preview/confirmation. Saved bindings stay pinned across restart; no authentication probing or automatic inference retry occurs.
- Saving a Custom draft first validates the unsaved endpoints, credential patches and sharing intent. A mismatch identifies the affected App and opens its relevant field/advanced settings without writing a partial Provider. Authentication or tenant conflicts never show the generic refresh message reserved for actual revision/preview expiry. The editor is disabled while saving.
- Protocol-only rebinds with unchanged credential source preserve capacity pools; service saves/rebinds preserve share URLs, grants, Token/USD-equivalent usage, pending quota policies and manual corrections. No production upstream or Router acceptance is implied by a local validation success.

- The page lists services rather than separate per-App service records. Each Bundle title shows the logos for every supported Claude, Codex, and Gemini Surface.
- Check the compact editor header, upstream account or credential summary, API and model summary, Agent clients, health checks and Access and permissions at 320, 375, 390, 768 and 1366 pixels in English and Chinese with both themes. Long IDs wrap within their cards. Check keyboard navigation, focus and visible errors.
- Agent clients follows Application interfaces. The summary groups client names and logos by reviewed support, including local-test-only clients. Verify the expanded limitations and saved request observations. Draft compatibility follows enabled interfaces. Observations never change reviewed support.
- The edit page has five sections: Connection, APIs and models, Access, Health checks and Advanced. On wide screens they form a left navigation and on phones a horizontally scrolling tab strip. Each status dot matches its section and has a text equivalent. Switching sections keeps the draft, needs no save and hides any revealed Key. Collapsible details inside a section start collapsed, and manual changes persist per workspace and Bundle. Deep links and error navigation open the right section and temporarily reveal the relevant control without overwriting saved preferences.
- Search for 百炼 and distinguish the China and International entries. Filtering keeps the selected type, ID and draft. Selecting a type card opens the connect page directly; there is no Next button. Change the type from the connect page, cancel, and verify notes and credentials survive. Confirm it and verify the old configuration is discarded. The connect page starts at the top, shows only required fields and keeps the rest under More settings. A blank form shows no errors until Check or Save is used; then focus moves to the first problem.
- Opening or expanding a saved static-key Bundle must issue zero credential reads. Reveal one AWS slot, cancel a delayed read, collapse and reopen, then replace and undo a change. Clear and undo the optional session token. Duplicating a managed Bundle retains its account binding. No duplicate copies credentials or Share grants.
- Enter an invalid share-wide limit alongside a service edit. Verify zero writes before correction. Paused shares retain editable fields. Editing an old service without a share never creates access until Connect is selected. During a delayed initial read or a read failure, share activation and saving are unavailable. Check recovery after retry and a conflicting revision or deletion.
- Verify pending and rejected Router responses remain visible with a refresh action. The saved revision, exact access error and pending retry must reflect server responses. Verify a successful refresh, including a local-only Client.
- Create a Custom Bundle with only Codex enabled. After saving, change Responses to Chat or change authentication, save, and confirm the binding summary. Reopen and verify the protocol, auth field, endpoint, and retained credential; disabled Claude/Gemini must not require credentials. Cancelling confirmation leaves all server data unchanged.
- If share saving fails after service saving succeeds, the page must say which stage failed, retain the share draft, and allow retry without writing the service again. A lost service response must trigger a read-back and preserve entered values; it must not silently report success or automatically repeat credential writes.
- “Add service” starts with “Choose provider”. Selecting a provider creates the complete set of interfaces defined in the registry. The user cannot add or remove arbitrary interfaces.
- Choose a provider, configure credentials and use Save and connect without opening optional Access and permissions. Check the new address and connection dialog after sync. Duplicate a service and verify that the new share grants access only to the workspace owner.
- The Family selector has four product categories in fixed order: Custom, Sign in with an account, Plan keys, and Pay-as-you-go keys. Custom is pinned first without a repeated heading. Every other category carries one line saying what to bring, and fully verified types come first inside it. Every typed coding plan and Ollama API Key belongs to Plan keys. A future Family without an explicit category defaults to Pay-as-you-go keys.
- [ ] Each plan card names the plan and site. After choosing one, the key field says which key to use and links to where it is issued. A key with a documented pay-as-you-go prefix (Bailian, Xiaomi MiMo, MiniMax) shows a warning that disappears after correction and never blocks saving. Experimental types explain that real accounts have not been verified.
- [ ] Searching 千问, 豆包, 方舟, moonshot, 亚马逊, 订阅 and 套餐 finds the matching types. Searching claude lists only Claude accounts, the Anthropic key and Bedrock. A search without results offers Custom and opens its form directly. App buttons still filter by supported App.
- [ ] Volcengine Coding Plan saves with only the plan key. Its Access Key pair sits in an optional usage group that recommends a read-only sub-user. One key without the other is refused at the empty field. The card says usage is hidden and its link focuses the Access Key ID field. Plans without a usage lookup say so in gray, without a refresh button.
- Every visible, creatable Family appears exactly once, including Custom, and the matrix matches the provider coverage audit. OpenCode, OpenClaw, Hermes, Claude Desktop, Universal Providers, raw env/TOML editors, automatic failover, and outbound proxy controls never appear.
- Selecting Grok OAuth shows Claude and Codex interface rows. Existing Cursor OAuth and API Key bundles open a read-only migration preview with their saved models and share references. Starting Grok setup opens a new OAuth binding. Expanding another interface retains the current Bundle draft.
- Bundle name, Family identity, OAuth/managed account, shared credentials, common endpoint, shared driver options, test configuration, service-level timeouts, and Access and permissions controls remain at Bundle level.
- At 1360 and 390 px, create a Custom service with just a name, address and Key. All three APIs start with “Allow all models”. Check an upstream listing only `relay-model`. The amber summary and each API warning must wrap without horizontal scrolling. With one API enabled the warning appears in the result. Save remains available.
- Use the warning action. Only that API switches to a fixed model. Focus moves to the empty required input. Select a checked model and save. Verify that missing default test models use listed alternatives, manual choices survive, and editing or copying a saved service preserves its fixed models.
- [ ] 在 1360 和 390 像素宽度下新建 OpenRouter 服务，确认新建页、保存内容和首页摘要均为 Claude / Codex 不限模型，两种快速配置都不含自动检测模型，切回固定时 Codex 预填 `openai/gpt-5.4`，编辑或复制旧服务保留原模型。
- [ ] 在 1360 和 390 像素宽度下，用模拟账号新建 GitHub Copilot 和 Kiro 服务。核对默认设置、保存内容和首页摘要，页面不横向溢出。两个服务都按接口设置，不筛选请求。Copilot 显示「Claude / Codex · 不限模型」，Kiro 显示「Claude · 不限模型 · Codex → claude-sonnet-4-8」。
- [ ] 选账号后，选「只允许选中的模型」，从列表中勾选模型。切回固定时，Copilot 的 Claude、Codex 分别预填 `claude-sonnet-5`、`gpt-5.5`，Kiro 的 Claude 预填 `claude-sonnet-4-8`。保存后编辑或复制，固定模型不变。
- [ ] 在 1360、390、320 像素及深色模式下检查首页额度。手动和后台分别模拟断网、429、401/403、5xx 和解析失败，确认四种语言的原因能换行，刷新按钮可见，重载仍显示失败原因，首次失败显示「还没查到额度」。保留页面直到重置，确认已到期的 100% 变为空灰条，读屏不报旧值。两天前无重置时间的 5 小时窗口同样清空，7 天窗口保留灰色数字和数据时间。刷新成功后恢复颜色。核对可续期账号不提示登录失效，确需重新登录时入口仍可用。检查响应和提示无原始诊断、地址或密钥，失败不会额外触发上游查询、分享同步或阻断转发。
- [ ] 在 1360 和 390 像素宽度下分别触发个人额度、到期、名单、接口、个人并发和总并发限制。首页黄字显示邮箱或总上限与次数，长邮箱能换行，页面不横向溢出。并发前两次不提醒，第三次提醒。服务成功率和健康状态不变。
- [ ] 点击单组提醒，核对授权名单搜索框的邮箱、添加用户按钮或总并发输入框的焦点。修正后重新请求成功，刷新后提醒消失。市场管理的授权、租户视角和概览读取失败时不显示提醒。能看名单但无编辑权限时，单组提醒只显示文字。
- [ ] 多组时核对人数去重和次数合计，点击进入近 24 小时的分享被挡记录。使用统计核对分组、最近时间、已处理标记和打开服务入口，超过 5 组时先收起。查看记录时按分享、邮箱和具体原因筛选，记录显示分享名与原因，详情显示并发上限和处理建议。旧版通用 403 仍显示「请求没被接受」。
- [ ] 在 1360 和 390 像素宽度下核对「异常 N」与卡片一致，叠加类型筛选后拖动只调整可见项，页面不横向溢出。「全部」或异常归零后恢复完整列表。设置 → 连接 → 连接状态分开显示连接和服务异常，普通暂停单列，状态无内部词。其余连接正常时，重试中、到期、额度用完的分享各一个应显示「3 项需要处理」，均不计入已连上。启用中的分享缺少隧道记录时显示「未连接」。修改路由节点后点「查看」，取消时保留输入，确认后回到首页顶部，只显示异常服务。
- [ ] 在 1360 和 390 像素宽度下核对首页。无需悬停即可读到检测原因、相对时间和下一步，待复查为黄色。连续失败或需要重新登录时只显示对应提示。分享总览的异常标签旁有原因。
- [ ] 点标签和「查看详情」都打开同一诊断。切换接口核对上次结果、建议、时间、模型、HTTP 状态和耗时。没有记录时不显示上次检测，访客看不到历史错误。
- [ ] 没有分享时，从首页打开「诊断」。右上角 × 可关闭，说明与标题分隔线有间距。上次检测、运行结果和编辑页「健康检查」直接显示原因和建议，可见的原文默认折叠在「查看原文」中，通知不弹出原文。展开后长错误能换行、可复制，不含密钥。
- [ ] 用简体中文、繁体中文、英文和日文，在 390 和 1360 像素宽度及浅色、深色下核对两种诊断窗口。长服务名、链路和操作按钮不溢出。读屏可区分各段状态。连接诊断开始前链路全灰，测试中不能重复点击，成功后三段打勾。
- [ ] 在「连接 → 连接诊断」分别模拟服务地址 400、无法连接、非 JSON、401、429 和超时。有本机记录时仅服务标红，Router、Client 打勾。核对状态码、耗时、原因和建议与请求详情一致，不显示内部代号。触发分享额度或并发限制，确认 Client 标红、服务灰色，显示具体限制和建议。「打开服务」进入对应服务。
- [ ] 同一分享、应用有并发请求时，排除旧记录和不同状态码。记录晚到时保持测试中，最多再等约 2 秒，仅查询记录，不重发测试。「查看这次请求」打开正确详情，关闭或后退回到原测试结果。等待时切应用、关窗、退出登录，旧结果不出现。无查询权限时只显示原有失败摘要。
- [ ] 本机无记录时 Router 标红，后两段灰色。分别核对 401、403、429、502/503/504、其他状态和无状态码的提示。Router 请求自身失败时，在「连接诊断」和「支持模型」核对 401/403 的登录与权限、404/409 的分享变更、5xx 和断网的重连建议。「前往连接设置」打开「设置 → 连接」，不自动重连。
- [ ] 在 320、390、768、1360 像素下切换亮暗主题和四种语言。让同一服务的 Claude、Gemini 分别连续失败 3 次，核对两行「查看失败记录」后各有「重新检测」，额度提示可见、文字可读、能换行、无横向溢出。无权限或该接口不支持检测时隐藏对应按钮。
- [ ] 同时点两行「重新检测」，各测自己的接口，运行中的按钮禁用。让一行继续被限流，核对「刚检测过，还是失败：被限流」及原次数。另一行成功时仅该行消失并提示接口名，单接口服务提示「服务恢复了」。无需刷新，异常数随之更新，已无异常的服务从「异常」筛选中移走。
- [ ] 用授权测试服务确认，其他接口刚成功过、失败接口已连续失败至少 3 次且末次失败已过 10 分钟时，下一轮半小时检测会复测该接口。本轮测过的代表接口不重复测。复测不增加分享周期记录，不影响 Router 的代表接口结果。用上游错误触发通知，复测失败不重复告警，全部恢复后只通知一次，恢复满一小时后再坏可再次通知。单独限流不触发告警。
- [ ] 修好测试服务并保存，确认没有自动发起检测。点「现在检测」或「重新检测」，运行中不能重复点击。使用相同的检测模型成功后，无需等待定时刷新即可看到正常状态。无权限和不支持检测时没有检测按钮。
- [ ] 默认健康检查和「模型调用」先用 Codex，Copilot 用 `gpt-5-mini`，Kiro 用固定模型。关闭 Codex 后，两者都用 Claude 的 `claude-haiku-4.5`。两者的透传配置都不写自动选的测试模型，模型框显示「用工具自己的模型」和就近提示。用户自己填的测试模型仍会写入，并可在连接窗口更换。Kiro 的 Codex 不指定客户端模型。真实账号尚未验证。
- [ ] 在 390 和 1360 像素宽度、深浅两色及简中、繁中、英文、日文下检查「接口与模型」。从首页点模型进入，焦点落在选中项，范围选择整行没有蓝框。「能用哪些模型」在范围选择上方，选项说明用常规字重。用方向键依次切到「不限模型」「只允许选中的模型」「不允许选中的模型」「都换成同一个模型」。焦点可见，读屏读出组名、选项、说明和错误。只展开当前项，长模型名和错误消息不撑宽页面。
- [ ] 打开没有名单、空名单、有允许或禁止名单、指定单一模型的旧服务。前两种选中「不限模型」，其余与保存内容一致。打开时均无未保存提示。切换选项再切回，模型名、名单和待添加的输入都保留，隐藏项不阻止保存，也不写入。保存、编辑、复制和导入后核对结果。
- [ ] 分别打开 Copilot、Kimi 和其他服务，核对四种语言下的卡片标题与左侧「接口与模型」一致。
- [ ] 分别在共用和分开设置中选择「都换成同一个模型」。模型名为空时，字段和底部用普通色提示「请填写回答用的模型」，状态点不红，保存不可点，影响框不列这项。点底部提示，焦点回到对应输入框，提示和状态点变红。填好后核对影响框和保存按钮，再清空，确认立即报红。切回「不限模型」后不再受空输入阻挡。
- [ ] 刚选两种名单时，空名单的字段旁和底部均用普通色提示「请至少选一个模型，或改选『不限模型』」，输入框和状态点不报红。点底部提示后焦点回到对应接口的选模框，提示和状态点变红。另试无效 ID、删掉最后一项和清空，均应报红。空名单在 Client 和 Router 内嵌编辑中都不能保存，只有明确选「不限模型」才取消限制。
- [ ] 「所有接口一样」直接显示设置，下方可共用的接口行不重复说明。「每个接口分别设」沿用原设置。改成不同的名单后切回共用，检查来源选择、变化预览和取消行为。只有一个接口时不显示范围选择。只能沿用工具所选模型的服务仍可设置名单，只能使用某个模型的接口显示说明。
- [ ] 只能用工具所选模型的服务显示原因和前三个单选项，名单编辑框在选中项下方。只改配置或只改共享时底部不显示类别，两处都改时显示「未保存：配置、共享」。
- [ ] 在 Router 分享中关闭一个接口，保存后重开，核对模型设置和 Client 原有接口开关。取消编辑不写入。出租中的服务收紧模型范围时核对买家提示，放宽范围时不误报。保存前检查橙色框标题「保存后，正在使用的人会受影响」和「Claude：不限模型 → 只允许 3 个模型」等变化提示。
- [ ] 对已发布的分享，分别通过改服务名单、改分享绑定、导入和恢复备份触发预留。核对本机提交、分享发布成功后立即发出 `pending` 和 `confirm`。在正常网络下，保存后 2–3 秒内再次改名单应成功，报价和下单恢复。仅改名称或首次发布未取得预留回执时，没有额外对账请求。模拟确认失败或写锁持续繁忙，检查后续心跳能完成确认。
- [ ] 用已分享的三接口服务保存、修改和清除名单，重开核对结果。分别模拟 Router 拒绝预留、断连、预留响应丢失、版本不支持、租约保护和上次同步未完成。确认本机仍是原设置，页面说明没有保存并保留输入。等连接恢复、心跳完成对账或解除限制后，直接重试。另测浏览器到 Client 的写入响应丢失，仍须提示核对保存结果。
- Under “Set each separately”, expand an interface to edit its model settings. Keep custom endpoint, protocol, authentication, credentials and headers editable, including on a single-interface Family. Shared rows without editable fields have no disclosure arrow. The enable switch works independently.
- In Client, hover over the interface info icon to inspect the saved runtime. Switch between summary and JSON and copy the JSON. A draft change must leave saved values intact. Router Share editing must not expose the runtime.
- For WorkBuddy and CodeBuddy, inspect the All, Selectable and Restricted tabs in both sites. Check the CLI counts, comparison differences, per-ID restrictions, context, price and default reasoning. Search for a disabled or comparison-only model and verify it cannot change the draft. Switch accounts while discovery is pending. A failed comparison must leave the primary list and admin session intact. Confirm a signed manual Share refresh never advertises diagnostic rows.
- In both editors, check model details with hover, keyboard focus and touch. Move into the panel, pin it, dismiss with Escape, then hover and leave again. Check narrow frames for clipping or layout jumps. Missing models, authorization problems, cooldowns and stale catalogs remain visible without opening details.
- [ ] 在 Client 和 Router 内嵌编辑中，选名单后立即出现候选。搜索片段不触发未保存提示，空名单只有搜索词时不能保存。连续勾选两个模型，搜索词保留。精确匹配时回车选中。切换选项、范围和卡片再返回，核对已选数量和标签，保存后名单中没有搜索片段。
- [ ] 目录加载中、失败、为空或没有匹配项时，合法新 ID 可点添加、按回车或直接保存。目录晚到且有匹配时，「保存时将加入」消失，直接保存不加入搜索词。粘贴逗号或换行分隔的多个 ID，原搜索词不加入，保留大小写并去重，超过 100 个、单个超过 256 字节或包含非法 ID 时整批拒绝。
- [ ] 名单和「都换成同一个模型」下，来源相同、未过期且显示时间相同的目录只显示一次更新时间。来源或显示时间不同、有过期目录时按接口分行显示，名称为 Claude、Codex、Gemini。
- Changing the automatic probe App and switching back restores its typed test model during this edit. In Health checks, Test connection and model actions target only the saved Bundle and respect capability availability. Check recent status, timestamp and latency separately from draft readiness.
- Use Check beside the Key before the first save, with a valid Key, an invalid Key, an unreachable address and an upstream without a model list. Results name each interface, its latency, HTTP status and a next step. A missing model list is not reported as a failed connection. Found models are offered in the model fields, and a fixed model the upstream does not list is named with a link to its setting. Send test message issues one real request per interface and may be billed; Check alone does not generate. Changing the address, Key or interfaces clears the result, and leaving the page cancels a running check. No Provider, Share, usage or health record is created. On a saved Provider, Check uses the stored Key unless a new one is typed.
- Automatic health-check App is read-only and always follows Codex → Claude → Gemini among enabled, probe-capable Surfaces. No manual selector appears; an untestable Bundle is labelled unsupported. The model resolves as Surface override → that App's Provider override → that App's Server default. Provider and Surface override inputs stay blank when inheriting and show the inherited value as a light placeholder that disappears on focus.
- Opening a legacy Bundle configured to test Claude while Codex is enabled displays Codex without applying Claude's model override to it. Disabling Codex changes the read-only App to Claude, then Gemini if appropriate. A failing or rate-limited selected App does not silently select a different API. Saving and reopening keep the fixed automatic policy.
- Request, first-byte, and stream-idle timeouts resolve field by field as service override → Client default. All three are entered and displayed in seconds. They appear once at Bundle scope, outside individual interface rows; blank inputs preserve inheritance and show the Client values as light placeholders that disappear on focus.
- No editable raw Provider JSON, env object, TOML, `settingsConfig`, `meta`, cache/thinking/governance switch, image model, or video model appears. Saved Surfaces may expose the secret-free compiled Runtime Plan under a collapsed, read-only Effective Runtime Configuration diagnostic with a copy action.
- Custom Header and Query authentication require an explicit header or query-parameter name. Custom Header names, extra Header names, URL fields, timeout ranges, and test-model length reject invalid values before save and are revalidated by the Client.
- Managed Families require one explicitly selected compatible Account shared by their enabled Surfaces. Account and quota refresh updates do not mark unrelated Bundle fields dirty.
- Static secrets use authenticated slot-scoped reveal and password controls. Opening or revealing a secret does not dirty the draft; edits submit `replace`, an unchanged secret submits `keep`, and clearing an optional secret submits `clear`. List and detail responses remain redacted.
- Disabling a Surface removes it from the Bundle's enabled App set. That Surface requires no credential, is absent from the active runtime index and routes, and is excluded from Bundle Share bindings; a read-only compile diagnostic may still be returned for editing.
- Fixed Family/Profile identity, canonical website, endpoint, protocol, and auth fields cannot be changed through display-name or metadata edits. The Custom Family exposes only the explicit custom controls allowed by the registry.
- The editor has exactly one global Save action at the bottom. There are no per-tab Save buttons, and saving submits the complete Bundle plus the one Bundle-scoped Share configuration.
- Create/edit/test/fetch-model actions follow the capability gates of the active Surface without introducing a current/selected service state.
- Bundle cards and the editor have no global current-service selector or automatic failover. Runtime routing is resolved from the request route, Bundle Surface, or Share binding.
- [ ] 首页卡片、编辑页导航和分享详情显示「不限模型」「只允许 N 个模型」「不允许 N 个模型」或「都用 X」。首页相同设置合并，指定模型可写成「Claude → X」。不同设置分别显示，长名称不挤压操作按钮。
- Saving, reloading, editing, and deleting a Bundle preserve its complete Surface set and revision. One confirmation removes an exclusively bound Share and its Bundle. Stale revisions, mixed bindings, active rentals and in-flight requests must block removal.

### 换供应商

- [ ] 在简中、繁中、英文和日文，亮暗两种主题，320、390、768、1360 像素宽度下检查菜单、弹窗和确认按钮。长服务名、接口名和模型名能换行，正文可滚动，键盘焦点清楚，页面没有横向滚动。
- [ ] 从卡片菜单、连续失败提示、登录失效提示、有人使用时的删除确认框分别进入。删除确认框说明换供应商可以保留地址和名单，按钮上下有间距，删除仍可继续。检查原来的接口重新检测和连接窗口工具连接状态。租客和无权限会话没有入口，直接打开链接也不能操作。
- [ ] 只有一个服务时可添加服务。未使用的服务在前，异常的服务靠后并仍可选。检查禁用行原因。直接打开和刷新 `?switchBundle=<id>` 不泄露人员或选择。同名服务用账号或地址前缀区分。长列表选中后只留一行与「重新选」，换回时也直接显示影响。预览时返回或关闭不提示丢弃，正在提交时禁止关闭。检查加载失败重试和关闭后焦点。
- [ ] 分别验证单向移交、双方都有使用者、三接口与单接口互换。核对近七天去重人数只计当前可访问者，本人另列。没人用的停用接口合并且不标红，对方没有其他使用者时只写一句。核对受限模型，目录不全时不作保证。对方也有人时明确列出改用的服务和人数，确认按钮显示「互换」。
- [ ] 制造版本冲突、挂售、出租、未结算、登录失效、无可用接口、跨账号重置周期和美元无法计量的情况，确认双方均未改变。账号周期错误可直接打开对应服务的「接入与授权」修改「额度周期」。用长请求检查等待数量、两秒重试、取消及一分钟超时。等十秒后核对直接切换按钮和中断提示，检查旧请求不向新服务重放、旧连接的新一轮请求需重连，已完成的请求仍归原服务和原用户。
- [ ] 在授权测试环境用原地址及原名单实际发请求，核对新上游，名单外请求仍被拒。检查地址、总量、每人已用量、限额、到期、并发、暂停、公开和仅本人状态，个人工具权限没有自动转给其他账号。首页卡片没有额外地址行。重启后复查分享页、统计的服务与地址，历史请求仍归实际服务，按人用量连续。
- [ ] 确认两份描述同步。模拟保存成功后 Router 同步暂时失败，核对未同步提示、重试后生效和「换回去」再次预览。检查恢复上游时原有接口限制不会放宽。

## Shares

- [ ] 在简中、繁中、英文、日文和亮暗两种主题下，以 320、390、768、1360 像素检查「按服务 / 按人」。默认按服务，点「授权 N 人」按服务名搜索。分栏切换不增加返回次数，刷新 `?view=shares&tab=people` 仍按人，返回先关闭弹窗。地址和历史状态里没有邮箱、搜索词或草稿。租客、只读和分享地址都没有切换。
- [ ] 无人时可从「还没有分给别人」开始。大小写不同的邮箱合并，跳过本人、内部和已撤销授权。超过 8 人时按邮箱或服务名搜索。对照展开项核对前三个服务、其余数量、各自当前周期用量与合计、最近到期、到期或用完、只给自己和停用。租用市场单列且没有操作，同一邮箱的手动授权仍可管理。
- [ ] 用键盘给同一人勾选多个服务，检查新邮箱和「加服务」固定邮箱、已可用和整份租出、每个服务独立计算、Token 和到期快捷项、默认不限。开着「先只给自己用」时有提示，保存不关闭开关。核对读屏名称、焦点、进度、长邮箱和长服务名换行、对比度及横向溢出。
- [ ] 连点保存、模拟第二项失败和版本冲突，核对逐项结果、仅重试失败项、成功项关窗后仍在。关窗后入口先显示进度，结束后显示失败数。结果页不再显示表单的限额说明。
- [ ] 同名服务在按人列表、勾选、移除确认和结果中都带账号，无账号时带分享子域名。展开后只标出有问题的状态。320 和 390 像素下「已可用」尽量与名称同行，换行时行首无分隔点。
- [ ] 让两个服务先后同步。等待时只有一行同步提示，每 2 秒刷新分享列表。关窗、同步完成或满 1 分钟后停止快速刷新，超时仍未同步则提示检查连接。已拒绝、失败或不可用的服务在下方说明原因，不阻挡其他邀请。
- [ ] 邀请一次显示完整内容。单服务沿用原文，多服务逐份列出对方可见的子域名和地址，只写一次登录和取 Key 步骤。复制结果无站长自定义名、密钥、其他邮箱或内部报错。
- [ ] 「改限制」定位到该服务的指定邮箱。「移除」与更多里的「全部移除」先列清服务，取消不写入。公开服务说明仍可使用。确认后检查私有服务本机拒绝新请求，Router 同步后更新名单，历史用量、其他用户及同邮箱租用席位保留。分别验证并发改动重读一次后成功和仍冲突。

- [ ] 在 1360 和 390 宽度下检查总额度用到 90% 或距到期 3 天的提醒，确认用完或到期后首页显示原因，点击可定位上限或到期时间，调高上限、清零或延期并保存后可再次调用，手动暂停仍保留，页面无横向溢出。
- [ ] 同一 Bundle 开启 Claude/Codex/Gemini 多个 API 后，Router Client 卡片连接按钮左侧
  只显示一个供应商 Logo，且与 Client 保存的图标/颜色一致，接口图标独立显示。
- [ ] 修改名称/Logo/颜色后自动同步；页面刷新、runtime 更新和进程重启不恢复旧值。
- [ ] MiniMax、智谱、百炼、自定义等多 API 分享在市场只归入真实供应商的一个分类；
  自定义选择 OpenAI Logo 仍属于自定义，不按协议或名称猜品牌。
- [ ] 老 Client 缺身份时为未识别；历史多 Bundle 为混合，不归入任一绑定品牌。
- [ ] 先升级 Router 后升级 Client，已有分享自动补发；已有租约仍有效，额度、健康历史、
  快照和计费不因展示更新变化。此项须真实环境单独验收，不能由离线测试代替。

- Share status, owner, tunnel/subdomain, service binding, private/public-free access, authorized users and quotas, Router-managed grants, pending edits, and connect info are visible.
- One service maps to at most one share. All enabled Claude, Codex, and Gemini Surface bindings use that same share record, subdomain, and share URL; no per-App share URL is created.
- The Bundle editor keeps Access and permissions at Bundle level and uses the same bottom Save action. The Client derives bindings from enabled Surfaces.
- Custom multi-App sharing runs a Client-owned, read-only credential-source preflight. Matching primary keys, service/tenant scopes and authentication carriers permit one share; mismatched keys, hosts, tenant paths, carriers or extra authentication headers must show a localized reason without revealing credentials. A disabled, unconfigured Surface does not block sharing. Rejection retains the draft and creates no share.
- Changing one enabled Custom Surface's key to a different value while sharing is rejected atomically. Changing all enabled Surfaces together, or an explicit protocol/auth rebind that retains the existing share binding types and a matching credential source, preserves the share URL, grants, limits and consumed usage. A rebind that changes a referenced compatibility service type is rejected without writes; explicit rebind must not silently replace a share binding. Restart retains the valid share and its derived capacity pool. These are manual acceptance items, not a claim of live upstream or deployed acceptance.
- Enabling or disabling a Bundle Surface and saving reconciles that one share's bindings without changing its URL, access policy, limits, grants, or tunnel identity.
- Share owner is read-only and displays the tenant in a rented workspace or the Client owner otherwise. Share create/save requests do not submit an independent owner. Changing Client owner through verified email ownership updates every share and preserves a valid previous owner as shared access.
- New Bundle access is private by default. Verify that anonymous and unrelated visitors cannot see the card, detail URLs or map events. Check owner and authorized viewers, the public display preference, Free access and listing overrides, and the return to personal visibility.
- Select Private or Public free in the service editor. Public free permits signed-in Router users to invoke the share for free. The UI has no For Sale mode, authorized-email text box, Token Market selector or official-price-percentage input.
- Check that the reserved market role is read-only and links to the exact Share on the bound Router. Reject local creation and bulk edits for this identity. A user named token at another domain remains editable.
- Use an owner plus 0, 100 and 500 other users. Search email and filter roles, quota units and expiry. Check 25 rows per page. Select all editable matches across pages, change the filter to clear selection, then apply a batch and verify excluded users and protected grants remain unchanged. On mobile, each user has a compact row with all actions available. Editing Provider notes keeps the grant table stable.
- For Token and USD users, blank concurrency saves as 10. Explicit Unlimited retains historical unlimited grants. Unchecking restores the previous finite value. Share-wide concurrency is a separate setting. It starts at 8 for a new share; saved shares keep their value. The user dialog names the share total when it is the lower limit.
- “Authorized users and quotas” is the only manual ShareTo editor. Adding/removing a user updates `userGrants`; no second email list can diverge. In public-free mode these entries set individual quotas. Other users retain access.
- Router Share Market-managed grants are labelled and read-only. Saving ordinary share settings preserves them even when other authorized users are added, edited, batch-edited, or removed.
- Switching to public-free while the Router reports an active Share Market listing/subscription fails visibly and leaves the share private; after all market entitlements are released, the same save can succeed.
- With Just me for now off, share cards and read-only views summarize access as Private or Public free and derive the authorized-user list from active `userGrants`, not legacy ACL projections.
- Managed access has no stop or delete action. Paused legacy access requires explicit resumption. Restoring transport never resumes expired or exhausted access.
- [ ] 在 390 像素宽度下检查“访问方式”下的“先只给自己用”。开关有名称和说明，无横向溢出。切换后底部保存才生效，摘要与首页卡片同步更新。分别验证私有和公开免费访问，所有者能用，其他普通用户被挡。关闭并保存后恢复访问，授权名单、额度和已用量保留。正在出租或挂售时不能开启，已有付费授权仍可用。
- [ ] 简体中文、繁体中文、英文和日文下，在 390 和 1360 像素宽度、浅色和深色模式检查「接入与授权」。核对「地址前缀」及其报错、「接口地址」的工具用途，以及「连接」里分享链接旁的登录说明。
- [ ] 在四种语言、390 和 1360 像素宽度下检查「连接 → 快速配置」。默认选中「一直生效」。用键盘切换方式、应用和操作系统，确认方式保留、长路径能换行、页面不横向滚动。Windows 路径从 `%USERPROFILE%\` 开始。关闭再打开后恢复默认方式。
- [ ] 站长在 Client 打开「连接 → 快速配置」。核对最后一步随配置步骤顺延编号。用 Claude Code、Codex、Gemini CLI 的真实请求头分别发一句话，核对绿色「已连上」、时间、工具版本和模型。换用同接口的其他工具时显示实际工具名，未识别时省略。取不到本人邮箱时只说明收到请求和结果。
- [ ] 在 1360×1000、768、390、320 像素宽度、四语和深浅色下，停在「快速配置」顶部。最后一步在可见区域外时，「复制分享链接」和「测试调用」上方应有固定的一行状态。核对等待、绿色成功（实际工具及版本）、失败、暂时查不到记录；长文本单行省略。用鼠标和键盘点击整行可滚到最后一步。该步骤露出时固定行消失，滚出时恢复。读屏只播报一次。切到其他页签、租客、无记录权限和 Zen 服务均看不到固定行。
- [ ] 从服务卡片和编辑页分别打开连接窗口，切到非首个工具、Windows PowerShell 和「只用这一次」，滚到配置中间。同一分享同步从 synced 变成 pending 约 30 秒时，仍是原窗口，显示不可用提示并隐藏配置和密钥。恢复后核对工具、系统、方式、页签、滚动位置和等待起点，断线期间的本人调用能被发现，成功后不重新等待。另测 pending 时首次打开诊断、停用、到期、额度用完、同步被拒或权限撤销，确认不能借此进入配置。
- [ ] 窗口打开前本人近 7 天同一分享、同一接口的成功记录只显示为灰色「上次成功」，不停止等待。分别尝试他人调用、其他分享、其他接口、健康检查、内部补充请求、窗口里的「测试调用」成功和失败，均不应当成新工具请求。租客、无记录权限的分享地址和 Zen 服务没有这一步。
- [ ] 让工具请求先失败再成功。核对原因、建议和操作与请求详情一致。「查看这次请求」打开对应记录，后续成功不能打断阅读。返回后显示成功并停止查询。用四语、浅色和深色，在 320、390、768、1360 像素下检查长模型名和路径能换行、按钮不溢出，读屏会播报状态且不抢焦点。
- [ ] 等待两分钟，三个工具分别切换 macOS / Linux、Windows PowerShell 和两种使用方式。按顺序核对完全退出重开、上方实际文件路径（「只用这一次」改为同一终端）、完整密钥和 Router 拒绝时无记录的提示。
- [ ] 核对每 3 秒查询，5 分钟后每 15 秒，15 分钟后停止，点「继续等待」恢复。后台暂停，切工具、切页签、关闭窗口取消在途查询。连续 3 次失败才说明暂时查不到记录，恢复后说明消失，期间仍能复制配置。
- [ ] 用简体中文、繁体中文、英文和日文，在 390 和 1360 像素宽度及浅色、深色模式下查看「快速配置」。模型和操作系统宽屏同排、窄屏换行，长模型名不撑宽窗口。用键盘展开、搜索、方向键选择、回车确认。连续按 Esc 应先收起列表，再关闭窗口。窄屏「支持模型」里的「用它」和复制图标能读出动作和模型名。
- [ ] 分别打开 Copilot、透传的 Kimi、OpenRouter、自定义服务、官方 Claude 账号和 Gemini 官方 Key。没有已保存的适用模型时显示「用工具自己的模型」，配置不带模型。只有非官方服务提示找不到模型时在这里选。检查手填测试模型可见、可换、可清除。「都换成同一个模型」只说明实际回答的模型，不显示选择框。
- [ ] 「只允许选中的模型」优先用名单内非自动的测试模型，否则用名单第一项。仅显示名单内选项，不能选工具默认。「不允许选中的模型」隐藏被禁项。分别手输名单外和被禁的名称，检查提示、配置复制受限，改成允许的名称后立即恢复。
- [ ] 模拟数百个模型、慢响应、空目录和失败。打开下拉前不拉目录。「支持模型」与下拉共用同一请求和结果，点「用它」返回快速配置顶部并选中。加载中、失败和空列表时手填仍能复制，重试成功不覆盖手填。直连时核对本机已保存服务的模型目录。
- [ ] 三个工具各选不同的模型，切操作系统、使用方式、页签和工具后核对各自选择。复制两种系统和两种方式的配置，核对含引号、冒号、斜杠、方括号的名称。Codex 的 model 行和还原说明一致，Gemini 用 GEMINI_MODEL 或 -m。测试调用仍走原测试模型。关窗重开恢复默认，服务设置和浏览器存储不记录选择。
- [ ] 在 Claude Code 选 `relay-model`，核对「一直生效」和「只用这一次」里的主模型、Haiku、Opus、Sonnet、Fable 都指向它。用四语、深浅色在 320 和 390 像素宽度检查子任务提示可换行。逐一切换 `/model` 的 Default、Opus、Sonnet、Fable，再派发指定 sonnet、opus 的子任务。核对上游只收到 `relay-model`，统计里没有额外的 `claude-*` 失败。
- [ ] 切回 `claude-opus-5-6`，核对只设置主模型和 Haiku，提示改为后台小任务。OpenRouter 的 `anthropic/claude-sonnet-5.5`、Copilot 和 Kiro 的 `claude-opus-4.8` 也应如此。普通透传服务使用这些带前缀或点号的名称时，或服务设了允许名单时，四档都跟随所选模型。选择工具默认或使用固定模型时，配置里没有模型变量。
- [ ] 用隔离的主目录、测试密钥和本机模拟上游，分别按步骤保存 Claude 的 settings.json、Codex 的 config.toml 和 .env、Gemini 的 settings.json 和 .env。核对合并提示，保留已有无关项。新开终端直接启动三个工具，核对请求地址、密钥和可选模型。Gemini 首次启动及 `gemini -p` 无需选择登录方式。另测项目 .env 和信任提示。按说明换回原账号，确认 Codex 不再要求分享密钥。
- [ ] 在 macOS / Linux 和 Windows PowerShell 下，检查 Codex 的保存配置、一次性命令和复制文本中的 `model_catalog_url` 均为 `<base>/models`。启动后确认请求自动追加 `?client_version=…`。分别连接只返回模型 ID 的 Chat、Anthropic 和 Responses 测试服务。用全新会话在临时目录运行命令、读取结果、写入文件，再追问文件内容。确认 CLI 注册 `exec_command` 和 `write_stdin`，小目录中的模型收到完整工作说明。
- [ ] 分别从上游和本地关闭工具、声明不含 `tools` 的参数列表、设置 `shell_type: "disabled"`，确认 CLI 不提供命令工具。检查仅文字、已声明窗口和推理档位、固定模型、名单和别名。普通 `GET /v1/models`、页面能力标签、Claude Code 和 Gemini CLI 保持原状。
- [ ] 预热 Router 缓存后，检查 300 和 600 个仅含 ID 的模型无遗漏。前部模型使用完整说明，尾部用短说明，目录控制在 1.5 MiB 内且小于 Router 的 2 MiB 上限。确认合成条目有 `max_context_window: 272000`，无 `context_window` 和 `auto_compact_token_limit`。网页不显示默认窗口或图片能力。已声明的窗口和输入类型仍保留。
- [ ] 在命中 Router 缓存的会话中，确认长对话会自动压缩。另让模拟上游在达到压缩点之前返回一次上下文过长错误，检查 CLI 将用量标满，下一轮先压缩再继续对话。
- [ ] 直连 Client 检查仅含 ID 的自定义 HTTP 模型有 272000 窗口和图文输入。300 个模型均使用完整说明，600 个模型均可选，7 MiB 预算以外使用短说明。检查 gzip 解压与原文一致、ETag 复用和 304。对比原生 Codex 账号、Zen、固定模型分享的菜单和选模结果，确认原生目录的窗口和压缩阈值原样保留。
- [ ] 在 macOS / Linux 和 Windows PowerShell 下切到「只用这一次」，只显示终端步骤。检查 Claude 的文件优先提示和 Gemini 登录说明。Codex 用 `TOKENSWITCH_ONCE_KEY` 和 `-c`，在空目录中不生成 config.toml，已有配置时也不改写。
- [ ] 逐步复制，只有对应按钮显示成功，普通步骤不取密钥。含密钥的步骤复制后页面仍为圆点，未登录 Router 时分别检查占位和粘贴。切换应用、关闭窗口或退出登录后密钥不残留，迟到的响应不能写入剪贴板。
- [ ] 在简体中文、繁体中文、英文和日文下，用 390 和 1360 像素宽度、浅色和深色主题检查分享总上限、添加或编辑用户和批量编辑。Tab 顺序与画面一致，读屏能读出输入框标签、写法、换算及提醒，快捷按钮可用键盘操作、自动换行，页面和弹窗不横向滚动。
- [ ] 逐项选择无上限、1000 万、5000 万、1 亿、5 亿。分别输入 `50,000,000`、`5000萬`、`50 m`，核对保存后都是 50000000。超出安全整数、有非零小数余量、负数和新填的 0 均不可保存。重开已有 12345678、历史 0 和不限额度的分享，核对精确原值、旧值提示和未保存状态。新分享默认不限额度，总并发 8，新增用户默认并发 10。
- [ ] 在已保存服务打开「接入与授权」，再反复打开用户弹窗。只查一次该服务最近 7 天用量。成功至少 20 次时核对含缓存的总量、平均值和预计请求数，不足 20 次请求的额度用提醒色。样本不足时只给一般说明，查询失败时隐藏参照，仍可编辑保存。US$ 不出现 Token 预设或请求数估算。
- [ ] 总上限填已用值或更小，核对保存后包括自己在内立即停用的提醒，清零后消失，撤销后恢复。编辑单人时只在本周期已用量可靠并达到新上限时提醒，切换周期后不沿用旧值。两种提醒都不阻止保存。
- [ ] 展开限制后依次检查额度单位和数量、额度周期、到期时间、并发。Token 和 US$ 不限时隐藏周期，用户表仅显示「不限额度」。恢复上限后核对原周期、账号重置、UTC 锚点、能力和校准。用永久、7 天、30 天、90 天填入本地日期后手动调整，保存重开核对。
- [ ] 在 5 和 6 人之间增删用户，核对搜索和三个筛选的显示。保留已有筛选直至清除，首页带邮箱进入仍能定位并恢复全表。排除只读市场席位等不可编辑用户后不足 2 人时隐藏批量编辑。批量保存只影响勾选的字段和用户。
- [ ] 用键盘添加用户。默认只填邮箱，核对摘要中的额度、实际并发上限和有效期。输入错误格式、大小写不同的重复邮箱，核对即时提示。展开限制后检查无已用量校准，非法值不会藏在折叠区。添加后焦点回到原按钮，列表提示还没保存。编辑和批量编辑仍可校准用量、恢复系统统计。
- [ ] 私有分享分别新增 1、3 和 11 个邮箱后保存。逐人核对邀请中的邮箱、分享名和链接，复制结果与画面相同，不含其他人的邮箱、密钥、接口地址、上游信息或后台名称。长列表可滚动，按 Esc 关闭后焦点回到首页。重开编辑页可再次复制。所有者、未保存用户、市场管理的授权和租户视角没有邀请按钮。
- [ ] 用单独的合成用户打开分享链接，以受邀邮箱登录，在对应卡片右上角点链条图标，核对能生成自己的 Key 并看到配置步骤。核对系统不会自动发邀请。只改名称、只改已有额度、保存失败或公开免费时不弹邀请。开启「先只给自己用」、停用、到期、额度用尽或断开连接后，核对不可用原因和恢复后的重新复制。
- Share connect info can be inspected without exposing excluded client-only features.
- Automatic share monitoring selects one probe-capable App from the share's own enabled bindings in fixed Codex → Claude → Gemini order. A Claude-only share does not cause an extra unused Codex Bundle probe. Router-driven monitoring and the local fallback reuse an identical runtime's half-hour observation; historical other-App records remain history. Manual per-App connection tests remain available and do not change automatic selection. Local tests do not imply deployed Router or upstream acceptance.
- The full Shares page scrolls vertically to the bottom at both target viewports; expanding settings or request logs does not leave content clipped below the shell.
- Request logs show the selected share's recent seven-day history with correct token, status, latency, range, and pagination values; the table remains horizontally scrollable on narrow screens.
- After a server restart, requests written since the last usage snapshot still appear, and a completed streaming request keeps its final token and latency values.
- User Token periods show Lifetime, Daily, UTC calendar week, Every 7 days, Calendar month, and Every 30 days. The two fixed periods require a non-future UTC start time, preserve minute precision, and hide/clear that field for all calendar periods.
- Two share users with the same fixed period but different starts show independent current windows and reset countdowns. Changing a user's period or start recomputes the current window from request history instead of resetting usage to zero.
- Editing one user's quota shows the current-period consumed Token count, the current effective baseline, and the UTC window. Saving an explicit `0` is distinct from leaving the field blank; blank leaves the Server baseline unchanged, while “Clear baseline” removes it.
- A consumed-token edit accepts a past fixed-period start (including the previous 7/30-day phase), rejects a target below observed history, and after the save the next request is added to the saved target rather than replacing it. Router Share Market-managed grants remain read-only.
- The consumed-token dialog reads the effective value, the observed history floor, the UTC window, and the standing manual correction from the Client-returned `usageQuota` view. The browser never re-derives them from `usageRebase`, so a Client-side formula change cannot leave the dialog quietly disagreeing with the save it is about to submit.
- The share settings form exposes a share-total consumed-Token field separately from the per-user quota editor. It appears only for an existing share, submits only when the operator actually edits it, and leaving it untouched never overwrites requests that landed while the form was open.
- Setting the share total below its Token limit clears the `exhausted` state to `paused`; the share stays disabled until the operator resumes it explicitly. Setting it at or above the limit re-exhausts and disables the share. Clearing sets zero.
- The share total is a plain accumulator: unlike a per-user quota it is never rebuilt from Usage history, so an edit is a direct set and later requests continue accumulating on top of it.
- Provider official quota (upstream subscription/rate-limit state shown on Accounts/OAuth) stays display-only. It is external upstream data the Server cannot rebase; the only supported action is refreshing it from the upstream, never editing it locally.
- Reset usage on a share clears both the derived per-user snapshots and their operator baselines. After a reset no previously saved baseline reappears on the next request or reload.

## Usage

- [ ] 自定义服务选择 Chat 格式，用 Claude Code、Codex 和 Gemini CLI 分别通过分享发起流式请求。让严格模拟上游仅按需返回用量，核对 Claude 并行工具调用被打断后能补充文字继续，统计和分享各按实际 Token 增加一次，朋友用尽上限后下一次被拦。再让上游拒绝 `stream_options`，核对首次重试成功、同模型第二次直达，缺失用量如实显示。
- [ ] 从顶栏点一次「使用统计」或打开 `?view=usage`，弹窗只显示一次标题，筛选区占满整行，控件从左侧开始排列，保留五个表格标签。关闭后地址不再含 `view=usage`，其他参数和锚点保留。刷新后不自动重开。
- [ ] 分别点击首页请求摘要、连续失败的「查看失败记录」和多人被挡提醒。核对近 24 小时的服务、失败结果或分享被挡筛选，记录加载后自动滚到请求列表。关闭后焦点回到原按钮。从顶栏重新打开时显示当天数据，不沿用卡片筛选。
- [ ] 在 320、390、768、1360 像素宽度、四语和深浅色下，依次核对时间范围、接口图标、服务、用户、更多筛选和自动刷新。读屏能读出刷新间隔和当前值，可关闭或选每 10、30、60 秒。核对当天、近 24 小时、近 7、14、30 天和自定义范围。菜单、选中值和趋势图范围均使用本地语言，页面无横向溢出。日文 1360 像素下，服务和用户筛选框与相邻控件等高，长文字单行省略。
- [ ] 查看统计页的网络请求，核对每轮同时发出当前报表，等待全部返回后再计时。同批响应的 `scanMs` 一致。取本轮最大的 `scanMs` 为 S（缺失按 0 计），整轮浏览器耗时为 D。等待时间取所选间隔、20 × S 和 D 中的最大值，有新用量时将所选间隔替换为 5 秒。短时间连续请求只补刷一轮，取数期间不取消、不叠加、不清空数字。当天和近 24 小时数据少时，新增记录约 5 秒内可见。
- [ ] 将自动刷新设为 30 秒，模拟整页 4 秒返回且最大 `scanMs` 为 40，核对无延长提示，有新用量时在返回 5 秒后刷新。最大 `scanMs` 为 3500 时，核对 70 秒后刷新，按钮和下拉列表末尾均提示约 70 秒刷新一次，末尾小字能读屏、不可选择，等待不再超过所选间隔时提示消失。切换间隔或选「关闭」均立即整页取一次，正在取数时不取消、不叠加，选「关闭」后不再自动取数。核对四语、320 像素宽及深浅色。首次失败显示错误和重试入口，429 或 503 后无密集重试。
- [ ] 后台停留超过刷新间隔再回前台，只补刷一轮。未到期时回来不刷新。关闭自动刷新后，即使有用量事件或切回前台也不自动取数。改筛选、时间范围、切换标签、翻页仍立即取数。首页、分享卡片及展开的分享请求表保持原刷新节奏。
- [ ] 「更多筛选」原位展开分享、模型、结果、用量状态和客户端。选模型联动接口，选成功但没记到用量时联动成功。收起后逐个移除生效标签，再清除筛选，时间范围保持。核对从首页、失败原因和诊断相关入口带入的条件，进入服务再返回仍可直接看见。
- [ ] 当天首屏按顺序显示 Token 用量、总请求数、成功率、平均耗时四张卡片，390 像素宽度每行两张。内部调用、进行中、服务问题、未查明和没记到用量为零时不显示小字。点击 Token 卡片里的「N 次没记到用量」，核对只列成功且缺少用量的请求。
- [ ] 卡片下依次是「谁在用」、失败原因、趋势和明细。跨分享、大小写不同的同一邮箱合为一人，保留记录写法，只有能确认的站长标「你自己」。按 Token 降序先列五人，可展开其余。核对占比条、请求数和最近使用时间。展开后所有用户加不可点的「没记录使用者」与卡片总量一致，内部调用只增加 Token。仅站长、无分享请求、分享统计加载中或失败时不显示排行。
- [ ] 用鼠标和键盘点整行用户，核对全页筛选和「只看」提示，再点「看所有人」取消。服务失败先显示三行，展开后核对次数与最近时间。「被分享限制挡住」仍先显示五组。
- [ ] 「分享和用户」默认按用户汇总，仅多分享用户列出各分享。切到按分享，单用户分享只列一行。对照每次请求核算成功率和没记到用量的次数，点数字核对用户与分享范围。
- [ ] 卡片、排行、汇总表和趋势图纵轴及提示使用短写，核对简中 1.2 万、1.5 亿和英文 12K、150M，以及繁中、日文的单位。悬停和读屏核对精确数，单条请求仍显示精确数。
- [ ] 小于 640 像素时，使用统计请求记录第一行显示时间和结果，第二行显示用户、服务、模型和 Token，无需横向滚动。用长邮箱和长模型名核对截断、完整详情、键盘操作、翻页与返回焦点。640 像素及以上核对原桌面列。

- [ ] 在简体中文、繁体中文、英文和日文下切换浅色与深色。对照分享与使用统计中的同一条请求，核对本地时间、使用者、服务、模型、Token 合计、耗时、结果文字、颜色和状态码。分享记录在 1360 像素宽度下六列完整，390 和 320 像素下时间和结果同排。长邮箱、服务名和模型名不会撑宽页面。
- [ ] 混合成功、进行中和状态码为 200 但回答中断的记录。收起分享记录后，成功和失败数按结果统计，进行中不计入两者，摘要显示最近一次失败的原因。翻页再收起仍显示首页摘要。
- [ ] 在两张表中分别用鼠标、Tab 后按 Enter 或空格打开详情。焦点框清晰，读屏能读出查看请求的操作和时间。滚动时标题和关闭按钮固定，按 Esc 或点关闭只关详情，回到原行，页码、滚动位置和筛选不变。
- [ ] 在 1360×1000 和 390×800 下打开失败记录，首屏可见原因、处理建议和可用的「打开服务」。核对密钥或登录、额度、限流、超时、网络、对方服务、本机账号、模型、回答未结束、分享限制、调用方停止、请求被拒和未查明各类提示。分享限制指向相应设置并保留并发上限。
- [ ] 用同一真实分享在 Claude、Codex、Gemini 分别试「只允许选中的模型」和「不允许选中的模型」。覆盖普通、流式、计数、Gemini 路径和嵌套模型、Responses WebSocket 首轮和后续轮次，再核对本机调用。名单外的请求显示原模型，允许名单最多列五个及其余数量，禁用名单只提示换模型。核对 403、原错误码、provider 范围、未发往上游的标记及 Router 换候选。
- [ ] 在四语、390 和 1360 像素、深浅色下用含引号、换行、非 ASCII 和超长模型名检查首页、失败原因、模型页、筛选及请求详情。核对服务、接口、使用者和模型无溢出，旧记录显示「没记录」。失败原因里即使只被挡一次也列出，同一分享、使用者的模型限制合为一行。列前三个有名字的模型、各自次数、「另外 N 个模型」和总次数。「没记录」始终排最后，不占名额。只有一项时只写总次数，其他限制仍可见。
- [ ] 首页同一分享下两人近 24 小时各被模型限制挡两次时不提醒。一人达到三次时显示邮箱，两人都达到三次时合成一条，人数和次数只统计达标且确认仍受限的使用者。最多列两个不同模型名，多出时写「等 N 个」，不写每个模型的次数。同组旧记录只计次数。全是旧记录时不提醒。
- [ ] 从卡片、失败原因和详情各点一次进入「接口与模型」。仅放开前三个模型时仍有其他模型被挡，全部放开后显示「已处理」，首页提醒消失，重试成功。同组含有缺少模型名的旧记录时，先允许全部已知模型并保留其他限制，核对首页不提醒，失败原因仍列出该组且不写「已处理」。再改回「不限」，核对该组显示「已处理」，首页仍无提醒。对照拒绝前后健康、成功率、熔断、失败通知、分享额度和市场结算，确认拒绝没有记为服务失败或产生费用。
- [ ] 从两处详情打开对应服务，核对分享被挡时按分享绑定找到服务，已归档、退役或找不到的服务没有按钮。进入编辑页后没有残留弹框。租客只能查看当前工作区内原有权限允许的内容，独立分享授权视图不能打开工作区请求详情。
- [ ] 成功和进行中的详情无处理建议，首屏无空值占位符和内部代码。核对模型变更箭头、客户端版本、耗时和首字、输入输出和缓存读写及合计、超过一次的尝试、图片数量和尺寸。零值仍可见。必要信息后可按原方式展开「用量与美元额度」。默认收起的「技术信息」首行能复制请求 ID，展开后核对原始结果、错误、路由、账号、推理等级、FAST、流状态和用量信息。

- Overview cards and trends use the same half-open time range and global filters as every table. Request count includes only user inference; supplemental calls add Token volume without adding requests; health probes stay absent.
- [ ] 390 像素宽度下逐一切换四种语言，核对「请求记录、服务、模型、分享和用户、客户端」以及筛选项和按钮，文字完整、不溢出。英文标签为 Requests、Services、Models、Shares and users、Clients。
- [ ] 服务按 ID 聚合，接口计数显示为「Claude 2 · Codex 51 · Gemini 120」。模型按接口和实际使用的模型分组。客户端按名称和版本分组，保留最近成功与失败时间，历史缺失项显示「未记录」。
- [ ] 核对服务、请求记录、分享和用户及筛选菜单。唯一名称下不显示 ID，重名时仅显示前 8 位，短 ID 保持原样。同一服务的多条记录不算重名。只剩标识的服务显示「已删除的服务」和短标识。单条详情仍能查完整 ID 和原始代号。
- [ ] 在相同时间和筛选条件下，对照「失败原因」、客户端表和服务详情。各客户端按原因合并后应与总览各项一致，次数递减，合计等于失败总数。核对超过五类失败时仍全部列出，后端未查明的显示「未查明」，仅旧版接口缺少原因统计时显示「其他原因」。表格和悬浮提示中没有原始代号。
- Filters for Claude/Codex/Gemini interface, service, share, normalized user email, `(Surface, actual model)`, outcome, Usage state, agent client, and time range remain usable. Selecting a model also selects its Surface.
- The request detail's Request client shows the detected client and version (for example `WorkBuddy 5.11.3`), never the raw `User-Agent`. Client identity is self-reported by headers and is observation only.
- Request records use cursor pagination, preserve filter state, show final outcome/status, attempt count, Token observation state, and end-to-end latency, and open a complete lifecycle detail dialog without turning numeric zero into a missing value.
- All `/web-api/usage/*` requests require an authenticated Client session, return `{ data, meta }`, reject ranges over the 32-day detail window, and treat the selected range as `[fromMs, toMs)`. Trend queries reject a granularity that would exceed 2,000 points.
- Restart recovery marks unfinished requests interrupted, and completed streaming requests retain their terminal Token and latency values after reload.
- No model-cost CRUD, USD totals, cost columns, or provider cost-limit warnings are present.
- OAuth quota remains display-only unless the upstream reports an explicit, unexpired rate-limit or exhaustion state; share Token limits and Share Market seat pricing remain available in their owning screens.

## Settings, Auth, Router, Backup

- [ ] 所有者和租客按顺序看到「通用、连接、备份、高级」。四种语言在 390 和 1360 像素宽度、浅色和深色模式下分栏名完整同排，无横向滚动。只用键盘可切换分栏、开合各项。备份直接显示设置和列表，租客看到工作区备份。
- [ ] 分别准备 19、20 和 25 份备份，所有者和租客的列表都随分栏一起滚动。19 份直接显示全部，20 份起先显示前 10 份。点「显示全部（总数）」后核对顺序和操作。模拟空间不足，确认上方仍显示实际保留的自动备份数量。
- [ ] 通用依次显示语言、主题、登录、服务异常通知、版本与升级及有权限时的 Client 管理。语言和主题立即切换，主题只影响当前浏览器。核对 `?view=settings`、`?view=shares` 和有权限时的 `?view=terminal`。设置链接加 `&section=service-alerts` 定位通用，加 `&section=server-storage` 定位高级。检查自动展开、滚动、焦点及关闭后的参数清理。
- [ ] 高级依次为请求超时、健康检查、日志、远程排查、数据存放，页底没有保存栏。前两项分别改动和同时改动，核对保存从灰色变可点，折叠再展开值仍在。切分栏、关闭、后退时选择继续编辑，刷新时取消浏览器确认，草稿仍在。还原或保存成功后本项保存变灰，另一项仍受保护。模拟保存失败和服务器设置冲突，草稿仍在。
- [ ] 检查数字框下方的范围。分别输入空值、小数或越界数，保存时首个错误框获焦，框下提示准确范围。模型名正常时没有提示，留空或过长时保存分别显示「请填模型名」「模型名太长」。更正后保存收到成功提示，重新打开核对数值。确认首段等待时间下方的 Zen 说明及三个测试模型的名称。
- [ ] 数据存放能复制目录。迁移完成后，存储类型、迁移时间和旧文件备份路径只在技术信息里。分别检查旧格式、已校验、已准备、待迁移、失败及未知状态，标题有提示并自动展开，迁移、重试、撤销和重启按状态可用。租客只能看到由机器所有者管理的提示。

- [ ] 用四种语言在 390 和 1360 像素宽度及深色模式下检查「设置 → 连接」。默认展开「归属和地址」，「连接状态」收起，标题行保留状态摘要。首项显示只读 Router、安装说明和备份提示，长域名可换行。没有单独的 Router 栏或页底保存按钮。换绑归属邮箱直接验证新邮箱。首次安装仍可选择 Router。
- [ ] 公开地址换绑时，错码或过期只提示一次并回焦验证码框，保留输入和登录。成功后核对结果中的新邮箱，确认旧邮箱不再刷新设置、分享或连接。分别用「用新邮箱登录」、Esc、点击遮罩进入 Router 登录，旧账号仍在线时也能选择其他邮箱。旧邮箱在另一个标签页收到 `client-web-forbidden` 时可换号，页面不显示归属邮箱。仍有效的本机或 API Token 登录应正常刷新、关闭弹窗并显示成功提示。
- [ ] 用旧页面更换 Router 应看到拒绝原因，网页和已有分享仍可用。用旧版误改域名的测试数据启动，核对自动恢复后的本机网页地址、分享邀请和连接弹窗，以及再次重启后的连接。另检查正常分离部署与 Router 暂时不可达时域名不变。
- Verify first setup, Router password and email code sign-in, API token access, Router configuration, Client tunnel status and backup/restore.
- Open an owner console through a Client URL and in a Router frame. Settings → General explains where to sign out on the Router and has no sign-out button. Closing Settings keeps the console open. Signing out on the Router invalidates the window’s access.
- In a tenant console, Leave workspace clears that window and returns to the tenant sign-in screen. Check the lease and Router session remain active. With independent credentials, Sign out clears the saved credential and does not trigger automatic Router sign-in.
- Settings → Backup defaults to 12 hours. Check the first or overdue backup runs about two minutes after launch. Restart again and change the retention count. Both should preserve the next deadline. Changing the interval recalculates it. Disabling stops automatic creation and keeps cleanup active. Check that a failed attempt shows the reason, time and retry notice until success.
- At 1360 and 390 pixels, verify localized dates, sizes, names or types, and readable action buttons. Rename a backup and check the new name immediately. Check both confirmation dialogs identify the selection and restore warns of lost changes and a safety backup. Manual and renamed backups survive cleanup. By default keep three automatic backups plus three shared between pre-restore and other program-created backups.
- Without a downloaded copy, or 30 days after the last one, the Backup card says backups exist only on this machine. Nothing pops up. Download a backup: a short password or two different ones are refused in place, and the `.tsbackup` file arrives under the backup's date. The hint disappears.
- Restore from file on the same Client: the entry is marked Imported backup, the usual confirmation opens, and the restore finishes without a restart or a question about another machine. Try a wrong password, a file cut in half and another file type. Each shows one clear sentence, adds no entry and changes nothing. Cancel an upload halfway and start another at once.
- [ ] 备份后改两次分享权限和额度，每次确认 Router 已收到。分别用本机、租客工作区、换机和命令行恢复，核对原网址、权限和额度，确认后续修改也能同步。换机前停掉旧机器。连续恢复两次、恢复上次恢复后生成的备份、替换时断电和恢复失败都要核对数据。普通重启不应重置同步记录。
- [ ] 直接拷回旧数据目录，分别模拟 Router 设置较新和同一计数对应不同内容。其余分享和后续批次应照常同步，受影响的分享显示「没同步」，等待一分钟不再重发。核对首页只有一条提示，租客看不到覆盖入口。用键盘打开「用这台的设置」，取消或按 Escape 后焦点回到按钮，Router 内容不变。确认「覆盖」后检查失败说明、重试和成功后提示消失。四种语言在 1360 和 390 像素宽度下无横向溢出，不显示原始报错。
- Restore a backup of another test Client: the dialog names the original URL, says this machine becomes the original one, and keeps Restore disabled until the box is ticked. The page then explains where to sign in and with which email. After the restart, compare owner, URL, Shares, accounts and quotas on the original URL, and find the pre-restore backup in the list.
- Stop a test Client and run `tokenswitch-client backup import <file>`. The password is not echoed. While the Client is running, the command is refused.
- Rent out the Client: the owner's page is locked and the tenant sees only the workspace backup. Sign in with an API token on an unlisted Client: download and import explain that only the signed-in owner may do this.
- At 1360 and 390 pixels in all four languages, open the download, import and restore dialogs. Nothing overflows sideways, and every step, including the file picker and the checkbox, works with the keyboard alone.
- [ ] 「日志」只解释所选级别，调试和跟踪提示用完调回。核对请求记录的内容、排除项、用途和 Router 按需查看最近最多 100 行脱敏日志的说明。关闭日志或切换到非信息级别时，发送开关不可用且显示原因。
- [ ] 公开地址「设置 → 连接 → 归属和地址」只提供「重新连接」或身份恢复时的「重新检查」，没有启停按钮及停止说明。核对「归属邮箱」和「换绑归属邮箱」用词一致。重连不中断分享。模拟 Router 无法签发租约，卡片内外显示失败原因，恢复后显示「运行中」。
- [ ] 经公开地址调用停止接口和旧版更新命令写入 `stopped` 均返回 409 `client_tunnel_stop_needs_local`。挂售、出租或待结算时直连停止也应被拒绝。租客不能重连。
- [ ] 在简中、繁中、英语、日语下分别检查 390 和 1360 像素及深色模式。首次安装时子域名输入框和带文字的生成按钮在同一行，按钮位于右侧，点击后填入建议值。输入残缺邮箱时就地提示、不能提交。改为有效的长邮箱，提交前可读到完整收件地址且不横向溢出。
- [ ] 用合成邮箱安装但暂不激活。本机只显示部分邮箱，核对命令可复制。分别从本机、公开地址、分享地址检查未登录的登录方式、上下文和安装状态响应，不含完整邮箱。停机后用 `owner-email --set` 更正，旧地址被占时用新地址登录。激活后本机提示消失，设置仍显示完整邮箱，换绑仍要验证新邮箱。
- [ ] 初始化后刷新本机未登录页面，核对地址可打开、可复制。连接中和失败时显示简短提示，成功后提示消失。经 Router 的未登录请求没有 `auth.publicConnection`，直连时该字段只含地址和简化状态。
- [ ] 用 API Token 直连停止，确认网页和所有分享一起断开。另用旧版停止数据启动，核对本机页面显示已停止，恢复命令可复制。用脚本核对连接状态只计 1 项。普通断线时分享等候提示显示「等待对外连接恢复」。
- [ ] 在主机运行 `tokenswitch-client resume`，Router 可用时 15 秒内地址和原先开启的分享恢复，暂停项、名单、额度不变。本机页面无需手动刷新。分别模拟停用通知未送达、已停用但应答超过 2 秒。再次停止后新建和修改分享，等 3 分钟再重启，确认旧请求不会使连接恢复。
- [ ] 离线时执行 `resume` 后再启动，确认会恢复。关闭标记和停止状态同时存在时，一次命令处理两者。带 `--no-start` 不启动进程。两者都没有时不改动数据。损坏或过期的请求不能导致启动失败或恢复新的停止。
- [ ] 本机网页、换机网页和命令行恢复均保留目标机停止选择。运行中恢复停止时的备份，重启仍能访问。已停止时恢复运行时的备份，重启仍停止。另测仅有旧版停止记录的目标机器和全新机器，前者保留停止，后者默认尝试连接。请求文件不随备份迁移。
- [ ] 在简中、繁中、英语和日语下检查 1360、390、320 像素宽度和深色模式。长地址和命令可换行，状态与按钮不溢出，按钮高度至少 32px。
- Client tunnel owner is read-only; saving tunnel settings changes only tunnel fields and cannot bypass verified Client owner change.
- [ ] 首页分享与设置中的连接分开。分享页的连接设置入口应打开「连接」，后退回到分享页。
- For pages that offer Payout Information, verify one EVM address, explicit USDC/USDT selection, and one or more BSC/Base/Arbitrum One networks. Warnings prohibit secrets and identify the address as public/self-declared.
- Payout clear requires confirmation. A Router outage leaves the local save active and visibly reports pending or failed sync.
- Client-only settings are absent.
- Destructive actions have clear confirmation or disabled states.
- [ ] 核对版本本地日期与短编号，无日期时只显示编号。检查前只有检查更新主按钮。检查后或已有结果时核对有新版、已是最新、失败后重试、备用信息来源和不支持升级。版本读取失败时显示「没读到版本」，版本操作只留「重试」。模拟 GitHub 网络故障，确认有检查本机网络的提示，技术详情默认折叠。已下载待重启时「重启」为主按钮。核对升级中、退回上一版及租客检查后可升级。自动升级关闭时不显示检查间隔。
- Settings → General → Version and updates can start an upgrade from both localhost and a Router Client Tunnel URL; progress logs stream without 404/401 responses before process replacement, request URLs never contain access tokens, and the UI recovers the persisted task after the expected tunnel interruption.
- Under Version and updates, expand Technical details and copy the PID, live uptime and build information. Restart always requires confirmation. After restart, PID and runtime instance id must change and uptime must reset, including when the server was started through `nohup`.
- At 1360 and 390 px in all four languages, check the collapsed Automatic updates section inside Version and updates in owner and tenant views. A staged release shows the short commit, local deadline and active count, then the imminent restart message at zero. Check both skip reasons and the normal description. All lines and dialogs must wrap without horizontal overflow.
- Settings → General → Service Alerts sits above Version and updates and is collapsed. With nothing set, no `service-alerts.json` exists. For each of the six channels, check the fields and hint. Changing the channel clears the address. Save and test: the address becomes a mask of channel, domain and last four characters. A failed test shows its reason beside the button, keeps the settings and turns the collapsed summary red.
- Replace asks for the full address again and can be cancelled. Turning alerts off deletes the file without a confirmation. Toggle the quota switch and reload to confirm it was saved.
- With a troubled service and no alerts set, the home page shows the "Notify me" button next to the trouble filter. It opens the card expanded. The button is gone once alerts are set or the trouble clears, and never appears for a tenant. A leased workspace shows the card locked.
- At 1360 and 390 px in all four languages, check the Service Alerts card and the home button wrap without horizontal overflow. Complete the whole flow, including the channel list, with the keyboard only.
- With an authorized real channel, break a service and wait for one message. Restart the Client and confirm there is no repeat. Fix the service, make one successful request and wait for the recovery message.
- Start a long request and let an automatic update stage. Finish the request and leave an idle WebSocket connected. Check the service waits for ten continuous idle seconds. A new turn resets the timer. Check the six-hour limit, disable and re-enable, restart with the same staged file, and publish a newer release while waiting. A manual download with immediate restart unchecked must remain pending.
- Verify failed startup followed by recovery and a successful manual rollback both prevent reinstalling that commit automatically. Confirm a newer release is eligible and a healthy manual retry clears the matching record.
- Open Restart, Upgrade and Rollback with active requests, with zero and after a failed count query. Each opening reads a fresh count. Only positive counts show the 40-second warning. Rollback uses plain language without a file path.
- Closing/reopening the progress dialog or interrupting the stream preserves the task status; a service restart resumes at the persisted task and reports the running commit or a rollback failure instead of resetting to 0%.
- Publish a new mutable `latest` release and upgrade immediately: the staged binary commit must match the release target before the old process exits; a stale asset must fail before restart, and a replacement rollback must surface its final task logs after the Client Tunnel reconnects.
- Keep a Client Tunnel page and `/web-api/events` subscription open for at least two Router lease TTL periods; renewal must retain the same connection without periodic `404 unregistered-subdomain`, `503 connection-lost`, or HTTP/2 stream errors.
- Container deployments show self-update as unavailable and direct operators to deploy a new image.
- Settings → Advanced → Remote support shows permissions for status, logs, restart and upgrade. Without a key, check that only the no-key message appears. With a key, check the localized expiry time and punctuation. Check the collapsed examples and confirmations for restart and upgrade. Tenants see only their lease key controls.
- Settings → Advanced → Request timeouts persists the three timeout defaults in seconds in `server.json`; saving recompiles runtime plans without materializing inherited values into service records.
- Settings → Advanced → Health checks persists probe timeout, retry, degradation threshold in seconds, and Claude/Codex/Gemini default test models in `server.json`. Manual, scheduled, and Router-triggered probes use the same settings and fixed minimal `ping` prompt.
- A generated debug token is displayed once, expires within the selected 1-24 hour window, can be rotated/revoked, and never appears in `server.json` or API responses as plaintext.
- Through a Router Client Tunnel URL, exact `/web-api/debug/*` endpoints accept the debug Bearer token without a Web admin session; `/web-api/invoke/*`, `/web-api/admin/*`, unknown debug paths, malformed operation IDs, and query-string tokens remain protected or rejected.
- Debug log responses redact authorization, API-key, token, cookie, password, and secret assignments and do not disclose the host log path.
- Remote restart returns an operation ID before the old process exits. After reconnect, its persisted status reports old/new PID, strategy, stage, timestamp, and a health/version success or actionable failure message.
- Remote upgrade status and stream survive the expected process/tunnel interruption by reading persisted state; disabling a capability immediately rejects new requests made with an otherwise valid debug token.

## Accounts, OAuth, Quota

- [ ] 依次在 320、390、768、1360 像素宽度下，用简中、繁中、英文、日文和亮暗主题核对以下流程。使用长账号名和长服务名，确认无横向滚动，提示和链接清晰，Tab 可依次聚焦，Enter 或空格可操作，焦点可见。
- [ ] 在「账号」展开一种登录方式并完成登录。对照「添加服务」核对类型名，展开和收起时都能看到正在使用账号的服务，闲置账号只显示一次「没有服务在用」和「创建服务」。需重新登录、服务读取中或失败、租客或无新建权限时不显示创建入口。核对重新登录和服务链接仍可用。
- [ ] 点「创建服务」，直接进入填名称的一屏，类型和所选账号正确，无未保存提示。取消、Esc、浏览器返回能回到账号页，前进能再次打开。嵌入模式下取消回到账号页，宿主历史不变。确认网址不带账号标识。
- [ ] 首页没有服务时分别准备零个、一个、多个可用闲置账号。零个时保持原样，一个时点「用已登录的账号创建服务」直接填名称，多个时打开账号页。类型卡片仅在有可用闲置账号时显示数量，排序保持不变。
- [ ] 用两个 Kimi 账号新建服务。默认账号已绑定「Kimi 会员」时应选另一个闲置账号。两个都闲置或都在用时应选默认账号，失效账号排最后。模拟服务列表慢响应、读取失败和手选后刷新，再在表单内登录另一个账号。确认手选不被刷新覆盖，新登录成功后选中新账号，编辑和复制保留原绑定，默认账号不变。
- [ ] 检查下拉中的服务名、多个服务计数及下方共用额度说明。当前编辑的服务不计入，多接口只计一次。超过三个时仅列前三个可点击的名称并注明剩余数量。改名后点服务链接应先确认是否放弃，继续编辑可保留输入。共用账号可保存。服务表单没有「退出所有账号」，账号页仍需确认才能退出。

- OpenAI OAuth → 功能开关。窄屏下“服务档位”保持横排。图片接口、Responses WebSocket 默认开启，明确关闭后重开仍关闭。“端到端长连接”默认关闭，Responses WebSocket 关闭时它显示为关且不可操作，重新开启后恢复已保存的值。聊天自动生图默认关闭，关闭图片接口时隐藏相关子选项，折叠摘要只计算生效项。直连图片方式不显示文本驱动模型。用模拟请求核对未授权用户无法生成或编辑图片。
- OpenAI OAuth → 账号运维。Banked Reset 与邀请奖励各有独立卡片。使用本地模拟明细确认新账号和未配置账号默认开启，提前 3 分钟，打开页面不写入。关闭后重新进入仍关闭。重新开启或修改时间时显示跨入口扣券确认。取消不写入，越界值不能提交，其他关联服务重开可见同一策略。检查旧分享提示、关闭所有自动重置、下次检查、预计执行、最近回执和待核对提示。切换工作区后旧页面保存必须冲突。
- 邀请奖励仅用模拟数据。中文界面月度发送规则显示“本月已使用 0 / 10 个邀请”。分别检查奖励次数为 0、只有奖励规则、只有邀请规则和无次数信息的情况。不可把邀请余额当作奖励余额，查看时不得发送邀请。
- Manual/import-only account templates, refresh plan, quota refresh, Codex banked reset, Copilot/Kiro device flow, and OAuth preview/finish states are visible where supported.
- In Client mode, AuthCenter and every managed-account service editor use `/api/accounts/capabilities` as the authority. Loading or request failure must not expose an unverified binding control; metadata-only, deprecated, missing, or `inferenceBindingSupported=false` account types remain hidden or disabled. Static API Key/AWS credentials stay in the service form.
- CodeBuddy and WorkBuddy appear as separate AuthCenter entries with their local product logos, including before any account or service exists. Each uses the existing browser login/poll/cancel, credential preview/import, list/default/remove/logout operations and the correct product type.
- AuthCenter Buddy login/import site choices are independent per product, survive collapsing/reopening within the page, and reset on leaving/reloading the page. They never save a service preference or rebind a service. Each account row shows its own validated China/International site (unknown remains unknown), alongside the existing safe account label.
- Buddy login/import pins its starting site and locks competing actions. A completed import refreshes shared account/quota views even after closing its form, while obsolete responses cannot restore old credentials, previews, site choices, or account selection. Referenced-account removal/logout failures remain visible and preserve the account and bindings.
- Saving AuthCenter quota-refresh settings invalidates both existing Buddy quota roots only when their authoritative capabilities advertise live refresh.
- Trae SOLO, CN raw_chat and Intl raw_chat use a plain `http://127.0.0.1:<port>/authorize` browser callback and S256 challenge. After confirming on the Trae website, a remote user can paste the final callback URL from the browser's unreachable-loopback page into the same active login; localhost/SSH forwarding completes automatically. Parallel tabs cannot import another flow or ProviderType. Cancelled/expired/replayed callbacks never import credentials; the callback page, account view and logs never reveal codes, verifiers or device private keys. Real account acceptance remains `live_pending` until a separate browser receipt is recorded.
- AuthCenter and service creation omit Antigravity OAuth. Older authenticated login or Project commands receive the retirement response. Verify that a mixed share retains its other interface after migration.
- Verify that archived DeepSeek Official accounts are absent from the provider list, search, filters, edit links and account center. A renamed historical Web provider stays hidden. Sorting other providers preserves its position. DeepSeek API Key remains selectable for Claude and Codex.
- Quota refresh settings appear only when the capability matrix contains at least one `quotaCapability=live_refresh` entry with `supportsLiveQuotaRefresh=true`. Saving invalidates only authoritative live-refresh roots; imported-snapshot and cached-only accounts are not presented as live polling support.
- Claude and Grok subscription expiry uses the same monthly/yearly rule control; monthly day, yearly month/day, IANA time zone, next occurrence, automatic Grok precedence, legacy-date migration, save/clear states, and narrow viewport wrapping are verified.
- Real browser login is not shown as native until capability gates are explicitly opened after real credential validation.
- Tokens and secrets are never echoed back after save/import.

## Evidence

Record manual findings in the relevant implementation note or PR/commit summary:

- Date and commit.
- Viewport checked.
- Pages checked.
- Failures found and follow-up task IDs.

## Current Status

- 2026-08-03 non-browser validation passed: Rust format/check/test, Web typecheck/unit tests/build, Web runtime contract audit, Provider coverage audit, UI Provider matrix audit, and local HTTP smoke.
- No browser automation, screenshot test, or automated click flow was run.
- Offline release readiness remains `blocked_inputs`: real Router/OAuth/Share grant/Client Market credentials and deployment acceptance were not supplied. `RUN_TESTS=0` also records the readiness script's own local-test phase as skipped; the full local suites were run separately and passed.
- Server-owned zh/zh-TW/en/ja locale coverage remains statically validated. Human reviewers still need to check translated text fit in real viewports.
- Manual wide and narrow viewport checks remain pending for a human reviewer.

### 已绑定服务的模型目录

- [ ] CodeBuddy 与 WorkBuddy 分别切换两个站点。主 CLI 列出且声明推理能力的新原生 ID 可以选择，只有对照目录返回的 ID 不可选。
- [ ] Kimi Code 账号和 Kimi API Key 各自使用当前凭据。刷新得到空目录后，新选择与共享列表均不显示上一轮候选，已填写的固定值不被覆盖。
- [ ] Claude OAuth 成功取数后不附加内置建议。401 或 403 显示账号错误，管理员会话保留。临时失败时区分缓存与参考项。
- [ ] HTTP 只返回 ID 时，选择器标明能力待确认。全局固定值使用已启用接口的原生 ID 交集。修改密钥、区域、地址后，旧候选和稍后返回的旧请求均不参与选择。
- [ ] 内置套餐目录显示资料日期。Bedrock 显示区域可见范围及账号授权待确认。刷新、切换界面和搜索都不自动保存模型。

### Buddy 模型与图标

- [ ] CodeBuddy / WorkBuddy 的中国区和国际区账号分别检查：新增、编辑、未保存切换账号时，固定模型目录自动加载；旧目录和晚到响应不出现在新账号下。
- [ ] 同一模型目录的图片能力标签与 API 一致：支持图片、仅文字、未知分别显示；刷新／切账号不保留旧能力，auto 不被自动改成某个模型。使用无敏感信息图片检查支持图片的模型；固定文字模型明确报错，图片输入失败不触发换账号或重复推理。真实图片验收按产品／站点／实际模型单独记录。
- [ ] 全局与按 Claude/Codex/Gemini 固定模型均能搜索名称/ID、选择真实 ID、保留 auto 和手动输入；获取目录不自动选择或保存。
- [ ] 未选账号、加载失败、手动刷新、权威空目录、过期缓存、旧模型缺失的提示正确；失败不清空旧模型。
- [ ] 新增、旧记录、编辑、复制均显示相应产品 Logo；自定义图标优先，反复显示无渐变串色，打开旧记录不因回退图标产生未保存修改。
- [ ] Router Codex 最小文字测试达到实际请求上限时提示连接成功并保留 response.incomplete；真实错误、截断和取消继续失败，Claude/Gemini 原测试正常。

以上为待执行的人工验收项目，不代表本地单测或真实环境已通过。

### Buddy 登录与导入站点

- [ ] CodeBuddy / WorkBuddy 分别切换中国站和国际站，仅改站点即可保存；刷新、重新编辑、复制和 Client 重启后保持已保存偏好。保存失败时保留选择，取消编辑后保持原值。
- [ ] 旧记录优先采用绑定账号实际站点，无可用账号资料时显示国际站；打开页面及异步加载账号均不产生未保存修改，手动选择不被晚到数据覆盖。
- [ ] 当前绑定账号实际站点与新登录／导入偏好分别显示；切换偏好不会更换已有账号或模型，无效或世代不匹配的账号显示实际站点未知。
- [ ] 登录启动、轮询和导入请求期间锁定站点，登录与导入互斥；成功、失败、取消后解锁。导入预览随站点／产品切换清除，离开后旧响应不影响新表单。
- [ ] 在“认证”弹窗分别展开 CodeBuddy、WorkBuddy。将新登录站点选为与失效账号不同的站点，点击该账号的“供应商账号需要重新授权 · 站点”。检查授权链接、原账号提示和取消按钮在该行出现。取消、关闭弹窗或登录其他账号后保留原绑定。使用原账号授权成功后提示消失，默认账号和新登录站点保持原值。

以上站点交互仍待人工页面验收，本地单测不代替实际视口或真实双站登录验证。


### Buddy 积分摘要

- [ ] 分别为 WorkBuddy 和 CodeBuddy 核对同一示例。账号有注册奖励 291.97/1500、两笔签到 0/100 和已用完的基础包 500/500 时，卡片摘要显示“已用 291.97/1700 credits”，悬浮显示剩余 1408.03。已用完的包和过期批次均不计入摘要。
- [ ] 只显示仍有余额批次的最近一次失效倒计时，悬浮仅显示该时刻。到期后移除整批并切换到下一个有效期限。周期重置不替代失效。部分期限未知显示“最近已知到期”，全部余额期限未知显示“到期时间未知”。
- [ ] 全部用完显示“暂无可用积分”且没有到期时间。仅剩过期余额时提示待刷新。刷新失败仍保留可用的官方今日和本月用量。
- [ ] CodeBuddy 列表和编辑页的“账号积分”均合并有效批次，不按包名拆分。国际站有明确月度重置时核对最早事件，跨期未刷新的月度额度退出汇总并显示提示。明细仍可查原批次。不同产品、站点和账号独立。手动刷新维持绑定产品与账号，不触发签到。

### WorkBuddy 和 CodeBuddy 自动签到时间

- [ ] 将多个账号的签到时间设为 09:00。核对输入框和折叠摘要保留 09:00，“下次执行”按各账号调度时区显示 09:00:00 至 09:10:00 之间的计划时间。同一账号当天刷新页面、重启服务或切换绑定服务后，排期保持一致。
- [ ] 将时间改为 23:59，核对计划不跨日。手动签到、首次核实时区、失败退避及待确认查询保持既有节奏。签到确认后检查次日排期。

### CodeBuddy 国际个人账号签到权益（真实验收待执行）

- [ ] 编辑已保存的国际个人账号服务，展开“账号运维 → 签到领积分”。确认账号名称、桌面参与路径、官方规则链接、四个套餐的每日与三档额外积分。窄屏、深色模式和四种语言下表格可读。
- [ ] 切换新登录站点不影响卡片。国内、企业、缺少权益标记、未保存改绑、身份版本变化时隐藏。需要重新授权时禁用刷新并保留原账号修复入口。
- [ ] 打开卡片只读取本地策略和积分缓存。点击“刷新积分”仅刷新原账号额度。核对未识别包名、部分数据、过期、冷却、刷新失败和跨账号迟到结果。旧服务端只提供权益标记时保留原说明和积分查询。没有签到历史列表、国内成长活动或推算的月进度。
- [ ] 首次有效绑定和无显式策略的旧账号默认开启 09:00，官方规则和风险提示可见。没有单独的查询按钮。核对列表摘要、编辑页及折叠状态能分别辨认今日状态和自动签到设置。关闭或修改时间后重启、重新绑定仍保留。恢复旧备份后保持关闭。
- [ ] 无需打开编辑页，旧缓存缺时区或首次核实由后台只读查询。核实前能关停或改时。有效活动时区优先，仅缺时区时显示“本地调度 · 北京时间”。调度到点重新查证未签后才提交。无状态、时区无效或冲突、需验证或登录域没有该接口时，停止提交并保留桌面参与方式。
- [ ] “立即签到”在首次使用或自动关闭时仍先核对状态，仅明确可签时提交一次。已有时区或来源改变时只更新状态并关闭原策略。未决提交跨日仍只核对。
- [ ] 同一账号的多个已启用服务当日只提交一次。关停、解绑、时区变化或身份过期时阻止在途自动提交。核对未知回执只查状态，确认后按原账号刷新真实额度，期间不切换凭据或计费域。

### WorkBuddy 每日签到与活动（真实验收待执行）

- [ ] 在 WorkBuddy 服务编辑页展开“账号运维”，核对操作账号、“自动签到”开关、帮助提示、签到时间和“立即签到”。收起后显示已保存的签到时间、关闭或暂停状态，再展开时保留未保存的时间。重新授权提示在卡片外仍然可见。
- [ ] 国内和国际账号即使已有多条签到记录，也只显示签到状态、排期和相关提示，不再列出签到历史。修改时间后才显示“保存时间”。国际站当天最新回执可显示明确的零积分和连续签到天数。
- [ ] “上游连接”下方没有独立的签到卡片，认证中心及 OAuth 登录区域没有签到控件。新建或改绑未保存时仅提示保存，服务列表仅显示摘要。
- [ ] 中国站个人账号首次有效绑定和无显式策略的已有绑定默认开启，起始时间为每天北京时间 09:00。刷新页面、重启和迁移后保持明确关闭、自定义时间及当天已签到记录。
- [ ] 多个接口或服务绑定同账号共享一份策略。修改开关和时间单独保存，打开页面不执行签到。移除最后一个有效绑定后停止自动提交，待确认结果仍可只读核对。
- [ ] 企业账号和 CodeBuddy 不提供 WorkBuddy 签到或活动动作。切换新登录站点不改变现有资格，过期绑定和载入失败不会操作替换账号。
- [ ] 签到失败文案含“已签到天数”时不确认成功。处理中仅允许按退避核实。国际站已签到但无有效时区时显示上次核实结果，保留“只查签到状态”，禁用“立即签到”。补齐时区后以新查询为准。
- [ ] 授权失效时反复打开编辑页，控制台保持登录，原有模型和草稿保留，显示暂停状态和“重新授权原账号”。按绑定产品和站点完成授权。登录其他账号时保持原绑定。重新授权成功后恢复目录及到期签到。真实管理员会话过期仍续期或退出。
- [ ] 手动签到过程中重复点击、多个页面和客户端断连不会重复提交；成功/已签到后刷新资源包，原有官方请求用量、推理冷却和分享额度保持。
- [ ] 上游活动关闭、认证失效、限流、断网和结果待确认分别显示；重启后待确认任务只读核对，跨日回执不能确认新的业务日。
- [ ] 国际个人账号首次绑定保持关闭。“只查签到状态”不提交签到，缺少今日状态时手动签到停止，未核实站点时区时自动开关不可用。核对跨日归属和实际回执。
- [ ] 只有已有效绑定的国内个人 WorkBuddy 账号能看到成长与奖励。核对成长任务、猫猫旅行、连续活跃与补签、成长抽奖、限时活动五张卡能分别展开，窄屏和深色模式下开关、复选框、说明和摘要不重叠。定期同步日历位于连续活跃卡。
- [ ] 展开账号运维只查缓存，同步时失败模块显示缺失，未获取的结果与零次数可区分。跨卡修改自动选项，折叠子卡后再展开仍保留草稿。保存或取消针对全部活动，清除选项后取消可恢复。关闭其他自动选项后仅选择一个成长任务不应派出、用卡或抽奖。未完成任务没有领奖按钮。
- [ ] 首次领养默认关闭。“成长任务”和“猫猫旅行”共用“自动领取一只 Buddy”开关。未接取的 `single` 首次任务可以在成长任务内确认接取，或开启自动领取并保存。核对接取结果期间不重复提交。仅有接取回执时不计入预告积分。`auto` 和 `beginner` 不发送接取请求。
- [ ] 新手任务未达标时显示真实进度和引导。手动同步时如官网任务状态不一致应显示差异。显示开关关闭不代表没有 Buddy。任务已领取但实例缺失时明确提示。
- [ ] 达标后，确认协议未签署时才可在“成长任务”和“猫猫旅行”查看首领奖励协议。核对账号，确认框默认未选，折叠、换号、刷新导致快照变化后原确认失效。只有本人确认才提交协议，回读未确认或资格变化时不领取。旧版声明及自动策略均不会触发签署。
- [ ] 只改草稿、展开卡片、同步活动都不提交接取或领养。保存自动领取后，官方确认任务达标且本人已同意协议才领取一次。待核对时不重复领养或派出，关闭开关后仍会核对结果。已领养后开关消失，原目的地和旅行选项保留。
- [ ] 旅行的自动派出、到达领取、下一程开关互相独立。仅勾选下一程不能启动派出。缺行程号不允许领取。
- [ ] 中国站个人账号首次有效绑定及没有保存过活动策略的旧账号默认全开“连续活跃与补签”，无须打开页面或再次保存。核对日历同步、昨日补签、7/14/28 天自动兑换均选中，显示“关闭本组自动化”，默认保留卡数为 0。其他活动保持关闭。
- [ ] 修改或关闭本组时，保存前仍按原策略运行，取消可还原。关闭并保存后重启、重新绑定仍保持关闭。“一键全开”可恢复整组，保留卡数及其他卡片设置不变。核对已有活动策略、已关闭计费签到及恢复旧备份的账号。
- [ ] 活跃、计费签到、连续签到分别显示。昨日缺少分数、不可补或卡数不超过保留量时不自动消耗。每天自动用卡最多一张。缺周期、未解锁或独立领取规则不明确、有冲突时不自动兑换。兑换所得次数不自动启动抽奖。
- [ ] 常规抽奖和限时活动分别设置上限与保留次数。手动操作只在对应卡片内二次确认。确认时快照或策略变更会阻止提交，收起卡片再开需要重新选择。活动记录中仍可核对奖励和未决结果。重复点击、响应丢失、客户端断开和重启不触发重复扣减。恢复旧备份后自动策略暂停，未决记录保留。
- [ ] 两类 Buddy 的管理员可展开套餐、资源包和最近 7 天或 30 天官方用量。核对部分结果、零倍率、优惠时区及失效时间，确认分享未收到活动、报价或账单明细。
- [ ] 在授权真实账号上另行核对实际资源包奖励与周期，并记录真实回执。本轮离线测试不勾选该项。

## Claude OAuth manual limit resets

- Use a loopback fixture with an eligible saved Claude account. Check the subscription summary and the Router Share account line for a matching Limit Reset count, expiry countdowns and cache state. Expired grants disappear without reload. Older Router peers omit the field.
- Open account operations and check that Limit Reset uses the same card layout as Banked Reset. Verify the UTC expiry and affected windows. With a held but blocked or stale grant, click Use reset. A fresh refusal shows an explanation and sends no claim. Check that draft rebinds, setup tokens, paused grants, cooldown and missing eligibility cannot spend. A ready grant requires explicit confirmation showing the account and its affected windows. Cancel and verify no redemption request.
- With the fixture only, confirm once and simulate a lost response. Verify the receipt lookup, restart replay, and read-only recheck send no second redemption. Check that a five-hour reset leaves the shared weekly metering boundary unchanged.
