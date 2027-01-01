export function pages(t) {
  return {
    '': {
      title: t(
        'Velune — Native workspace for Codex, Claude Code, Pi and ACP agents',
        'Velune — 适用于 Codex、Claude Code、Pi 和 ACP Agent 的原生工作区',
      ),
      description: t(
        'Velune is an open-source workspace for coding agents. Manage Codex, Claude Code, Pi and ACP sessions on your desktop and continue from your phone or iPad.',
        'Velune 是开源的编程 Agent 原生工作区。在电脑上集中管理 Codex、Claude Code、Pi 和 ACP Agent 的会话，用手机或 iPad 继续同一段对话。',
      ),
      heading: t('One workspace for your coding agents.', '一个工作区，<br>多个编程 Agent'),
      intro: t(
        'Run Codex, Claude Code, Pi and ACP agents side by side. <span>Pick up the same sessions from your phone or iPad.</span>',
        '在电脑上并排使用 Codex、Claude Code、Pi 和 ACP Agent。出门后，用手机或 iPad 继续同一段对话。',
      ),
      sections: [
        [
          t('Work across projects', '同时跟进多个项目'),
          t(
            'Keep a refactor open next to a failing test. Use tabs, split views and separate windows to follow each conversation. See which agent is running and which needs a reply.',
            '一边重构代码，一边排查测试失败。用标签页、分屏和独立窗口跟进不同会话，看看哪些 Agent 还在运行，哪些在等你答复。',
          ),
        ],
        [
          t('Continue with another agent', '换个 Agent 接着做'),
          t(
            'Carry supported context into a new session with another agent. Tool calls and approvals stay in the original session. Velune tells you when it can’t transfer the context.',
            '把支持的上下文带到另一个 Agent 的新会话。工具调用和审批留在原会话，无法可靠传递的内容会有明确提示。',
          ),
        ],
        [
          t('Keep your own setup', '沿用已有的模型配置'),
          t(
            'Use the agents you’ve installed and their existing model connections. To choose models across accounts, configure providers and routing in Velune.',
            '沿用已安装的 Agent 和它们原有的模型连接。想在多个账号间选择模型时，可以在 Velune 里配置提供商和路由。',
          ),
        ],
        [
          t('Step away from your desk', '离开电脑也能处理会话'),
          t(
            'Pair your phone or iPad, open a conversation and send the next instruction. Your computer keeps running the tools, even after you close the mobile app.',
            '配对手机或 iPad 后，打开会话就能发出下一条指令。关闭移动端，电脑上正在执行的任务仍会继续。',
          ),
        ],
      ],
      answers: [
        [
          t('Does Velune include Codex or Claude Code?', 'Velune 自带 Codex 或 Claude Code 吗？'),
          t(
            'Install your preferred coding agent separately and connect your own account or API provider. Velune is an open-source native app that brings those agents and their sessions together.',
            '需要单独安装编程 Agent，并连接自己的账户或 API 提供商。Velune 是开源的原生应用，负责把这些 Agent 和会话集中到同一个工作区。',
          ),
        ],
        [
          t('Which platforms have downloads?', '哪些平台有安装包？'),
          t(
            'The public alpha offers macOS builds for Apple silicon and Intel, and an Android arm64 APK. Windows and iPhone require source builds. You can sign and install the iPad client from the Mac app.',
            '公开 Alpha 提供 Apple 芯片和 Intel 版 macOS 应用，以及 Android arm64 APK。Windows 和 iPhone 需要从源码构建。iPad 可通过 Mac 应用自行签名安装。',
          ),
        ],
        [
          t('Where do my sessions run?', '会话在哪里运行？'),
          t(
            'Your desktop host runs the agents and keeps their native history. A paired mobile device controls those sessions. Keep the host awake and connected for remote access.',
            '电脑运行 Agent 并保存原生会话历史。配对的移动设备可以控制这些会话，远程使用时请保持电脑唤醒并联网。',
          ),
        ],
      ],
    },
    'get-started/': {
      title: t('Install Velune and connect your first coding agent', '安装 Velune 并连接第一个编程 Agent'),
      heading: t('Get started with Velune', '开始使用 Velune'),
      description: t(
        'Choose a macOS or Android preview, connect Codex, Claude Code, Pi or an ACP agent, then open your first session in Velune.',
        '选择 macOS 或 Android 预览版，连接 Codex、Claude Code、Pi 或 ACP Agent，在 Velune 中打开第一个会话。',
      ),
      intro: t(
        'Start on the computer that runs your coding agents. Once your first desktop session is working, you can pair a mobile device.',
        '先在运行编程 Agent 的电脑上配置 Velune。桌面会话可以正常使用后，再配对移动设备。',
      ),
      platforms: t('Choose your build', '选择适合设备的版本'),
      builds: [
        [
          'macOS 15+',
          t(
            'Choose the arm64 ZIP for Apple silicon or x86_64 for Intel. Unzip the app and move it to Applications. The alpha is ad hoc signed and hasn’t been notarized by Apple. See the release notes for first launch instructions.',
            'Apple 芯片选 arm64，Intel 选 x86_64。解压 ZIP 后将应用移到“应用程序”。Alpha 采用 ad-hoc 签名，尚未通过 Apple 公证，首次启动请参考发行说明。',
          ),
        ],
        [
          'Android 9+',
          t(
            'Download the signed arm64 APK for remote access. If an older build has a different signature, keep it installed to preserve your data and pairings.',
            '下载已签名的 arm64 APK，用于远程控制电脑。若旧版签名不同，请保留旧安装，避免丢失数据和配对。',
          ),
        ],
        [
          'iPad',
          t(
            'Build and sign with your Apple team using the Mac app. You’ll need Xcode, Rust and the matching release source.',
            '通过 Mac 应用使用自己的 Apple 签名团队构建安装。需准备 Xcode、Rust 和对应版本的源码。',
          ),
        ],
        [
          t('Windows and iPhone', 'Windows 和 iPhone'),
          t(
            'Build from source. Windows can host agents. iPhone connects to a desktop host.',
            '从源码构建。Windows 可以运行 Agent，iPhone 用于连接桌面主机。',
          ),
        ],
      ],
      stepsTitle: t('Open your first session', '打开第一个会话'),
      steps: [
        [
          t('Install a coding agent', '安装编程 Agent'),
          t(
            'Choose Codex, Claude Code, Pi or an agent that supports the Agent Client Protocol (ACP). Install it on your computer and sign in with your own account.',
            '选择 Codex、Claude Code、Pi 或支持 Agent Client Protocol（ACP）的 Agent。在电脑上安装并登录自己的账号。',
          ),
        ],
        [
          t('Add it to Velune', '添加到 Velune'),
          t(
            'Open Settings, then Agent Runtimes. Use Quick Import or specify the path to the executable. Start with the agent’s own model connection.',
            '打开“设置 → Agent 运行时”，使用“快速导入”或填写可执行文件路径。首次使用可沿用 Agent 原有的模型连接。',
          ),
        ],
        [
          t('Try it in a project', '在项目中试一试'),
          t(
            'Open an existing conversation or start a session with that runtime. Pick a project and ask “Where does this project define its test commands?” Check the reply in the session.',
            '打开已有会话，或选择刚添加的运行时新建会话。选一个项目，试着问“这个项目在哪里定义测试命令？”，然后查看会话里的回复。',
          ),
        ],
      ],
    },
    'mobile/': {
      title: t(
        'Control coding agents from Android, iPhone or iPad | Velune',
        '用 Android、iPhone 或 iPad 远程控制编程 Agent | Velune',
      ),
      heading: t('Take a session with you', '用手机或 iPad 接着工作'),
      description: t(
        'Pair Android, iPhone or iPad with Velune on your desktop. Check progress, answer questions and send instructions to the same coding agent session.',
        '将 Android、iPhone 或 iPad 与电脑上的 Velune 配对。在同一个编程 Agent 会话里查看进度、回答问题、发送下一条指令。',
      ),
      intro: t(
        'Velune on your phone or iPad controls a desktop session. Your computer runs the coding agent and holds the session history. Keep it awake, online and running Velune.',
        '手机或 iPad 上的 Velune 控制桌面会话。电脑负责运行编程 Agent 并保存会话历史。请让电脑保持唤醒、联网，并持续运行 Velune。',
      ),
      platforms: t('Install the mobile client', '安装移动客户端'),
      builds: [
        [
          'Android',
          t(
            'Choose the arm64 APK from GitHub Releases. The mobile client needs Android 9 or later.',
            '从 GitHub Releases 下载 arm64 APK。需使用 Android 9 或更新版本。',
          ),
        ],
        [
          'iPad',
          t(
            'Install Xcode and Rust with the aarch64-apple-ios target. Sign in to Xcode and download the matching Velune source. Connect your iPad, trust the Mac and enable Developer Mode. In Velune on Mac, open Settings → Devices → Install on iPad. Choose the source folder, signing team and iPad, then install.',
            '安装 Xcode、Rust 和 aarch64-apple-ios 目标。登录 Xcode，下载对应版本的 Velune 源码。连接 iPad、信任 Mac 并开启开发者模式。在 Mac 的 Velune 中打开“设置 → 设备 → 安装到 iPad”，选择源码目录、签名团队和设备，再点击“安装”。',
          ),
        ],
        [
          'iPhone',
          t(
            'Build the iOS client from source with your own signing team.',
            '使用自己的签名团队从源码构建 iOS 客户端。',
          ),
        ],
      ],
      stepsTitle: t('Pair with your desktop', '与电脑配对'),
      steps: [
        [
          t('Create an invitation', '生成邀请'),
          t(
            'On the desktop, open Settings → Devices and create an invitation for a control device. Keep the QR code and invitation private.',
            '在电脑上打开“设置 → 设备”，生成添加控制设备的邀请。请妥善保管二维码和邀请内容。',
          ),
        ],
        [
          t('Check both devices', '核对两台设备'),
          t(
            'On your phone or iPad, add a device and scan the QR code or paste the invitation. Compare the codes on both screens. Approve the connection on the desktop only if they match.',
            '在手机或 iPad 上添加设备，扫描二维码或粘贴邀请。核对两端显示的核对码，一致后再在电脑上批准连接。',
          ),
        ],
        [
          t('Resume a conversation', '继续同一段对话'),
          t(
            'Choose the paired computer and open a session. Check progress, answer a question or send another instruction. Closing the mobile app leaves running work on the desktop.',
            '选择配对的电脑，打开会话，查看进度、答复问题或发送下一条指令。关闭移动端后，电脑上的任务会继续执行。',
          ),
        ],
      ],
    },
  }
}
