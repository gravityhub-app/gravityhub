import { useEffect, useState } from 'react';
import {
  AlertTriangle,
  BarChart3,
  BookOpen,
  CheckCircle2,
  Cloud,
  Info,
  KeyRound,
  Layers,
  Lock,
  Monitor,
  ShieldCheck,
  Sparkles,
X,
} from 'lucide-react';
import { IS_GATEWAY_ENABLED } from '../api';

interface UserGuideModalProps {
  onClose: () => void;
}

type GuideSectionId =
  | 'quickstart'
  | 'risk'
  | 'workspace'
| 'sync';

interface GuideSectionMeta {
  id: GuideSectionId;
  title: string;
  subtitle: string;
  icon: typeof BookOpen;
  tone?: 'danger';
}

const GUIDE_SECTIONS: GuideSectionMeta[] = [
  {
    id: 'quickstart',
    title: '快速上手',
    subtitle: '3 步完成导入与使用',
    icon: Sparkles,
  },
  {
    id: 'risk',
    title: '安全架构与合规使用须知',
    subtitle: 'Zero-Proxy & Local-First',
    icon: ShieldCheck,
  },
  {
    id: 'workspace',
    title: '工作台与多开窗口',
    subtitle: '主副窗调度与自动切号',
    icon: Layers,
  },
{
    id: 'sync',
    title: '用量、2FA 与同步',
    subtitle: '统计口径与多设备同步',
    icon: Cloud,
  },
];

const VISIBLE_GUIDE_SECTIONS = IS_GATEWAY_ENABLED
  ? GUIDE_SECTIONS
  : GUIDE_SECTIONS.filter((sec) => sec.id !== ('gateway' as GuideSectionId));

export function UserGuideModal({ onClose }: UserGuideModalProps) {
  const [activeSection, setActiveSection] = useState<GuideSectionId>('quickstart');
  const currentSection: GuideSectionId =
    !IS_GATEWAY_ENABLED && activeSection === ('gateway' as GuideSectionId) ? 'quickstart' : activeSection;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onClose]);

  return (
    <div
      className="guide-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="GravityHub 使用指南与安全架构说明"
      onClick={onClose}
    >
      <div className="guide-shell" onClick={(e) => e.stopPropagation()}>
        {/* Header */}
        <div className="guide-header">
          <div className="guide-header-left">
            <div className="guide-header-icon">
              <BookOpen size={18} />
            </div>
            <div>
              <h2 className="guide-title">GravityHub 使用指南与安全架构说明</h2>
              <p className="guide-subtitle">
{'多账号桌面隔离调度、只读用量核算与加密同步操作手册，建议首次使用前阅读「安全架构与合规使用须知」'}
              </p>
            </div>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            onClick={onClose}
            aria-label="关闭使用指南"
            style={{ flexShrink: 0 }}
          >
            <X size={14} />
            <span>关闭</span>
          </button>
        </div>

        {/* Body: Left Nav + Relaxed Right Reader */}
        <div className="guide-body">
          <aside className="guide-sidebar" aria-label="指南章节导航">
            {VISIBLE_GUIDE_SECTIONS.map((sec) => {
              const Icon = sec.icon;
              const isActive = currentSection === sec.id;
              return (
                <button
                  key={sec.id}
                  type="button"
                  className={`guide-nav-item ${isActive ? 'active' : ''} ${sec.tone === 'danger' ? 'is-danger' : ''}`}
                  onClick={() => setActiveSection(sec.id)}
                >
                  <Icon size={16} className="guide-nav-icon" />
                  <div className="guide-nav-text">
                    <span className="guide-nav-title">{sec.title}</span>
                    <span className="guide-nav-sub">{sec.subtitle}</span>
                  </div>
                </button>
              );
            })}

            <div className="guide-sidebar-tip">
              <ShieldCheck size={14} color="var(--status-ok)" style={{ flexShrink: 0, marginTop: 2 }} />
              <span>
                所有账号凭据与 2FA 密钥均使用本机 AES-GCM 加密保存在用户目录，绝不向第三方上传明文。
              </span>
            </div>
          </aside>

          <div className="guide-content">
            {currentSection === 'quickstart' && (
              <div className="guide-article">
                <div className="guide-section-head">
                  <Sparkles size={18} color="var(--accent-primary)" />
                  <div>
                    <h3>三步快速上手</h3>
                    <p>从导入账号到开始多窗口协同，全流程约 1 分钟即可就绪。</p>
                  </div>
                </div>

                <div className="guide-callout guide-callout-warn">
                  <AlertTriangle size={16} style={{ flexShrink: 0, marginTop: 3 }} />
                  <div>
                    <strong>重要前提：请先确认本机网络代理已连通</strong>
                    <p>
                      导入账号、刷新配额及桌面端登录均需要能够稳定访问 Google 服务。建议固定使用支持的地区节点（如美国、日本、新加坡等），切勿使用频繁漂移或地区受限的公共代理。
                    </p>
                  </div>
                </div>

                <div className="guide-step-list">
                  <div className="guide-step-card">
                    <span className="guide-step-num">1</span>
                    <div className="guide-step-body">
                      <h4>导入账号凭证</h4>
                      <p>
                        进入顶部「工作台」，点击右上角「添加账号」按钮，支持三种常用方式：
                      </p>
                      <ul>
                        <li>
                          <strong>粘贴 JSON 批量导入（推荐）</strong>：直接粘贴或拖入账号 JSON 内容，软件会自动校验每个账号的有效性与套餐档位并批量入库。
                        </li>
                        <li>
                          <strong>浏览器 OAuth 授权登录</strong>：一键调起本机默认浏览器完成 Google 官方授权回调。
                        </li>
                        <li>
                          <strong>粘贴 Refresh Token</strong>：支持粘贴以 <code>1//</code> 开头的 OAuth Refresh Token 或回调链接。
                        </li>
                      </ul>
                    </div>
                  </div>

                  <div className="guide-step-card">
                    <span className="guide-step-num">2</span>
                    <div className="guide-step-body">
                      <h4>查看实时配额池与健康体检</h4>
                      <p>
                        导入完成后，后台会自动执行真实可用性（TOS）体检与实时配额刷新。账号列表会按套餐档位、模型覆盖完整度与剩余额度自动从高到低排序，异常或受限账号会自动沉底并跳过调度。
                      </p>
                    </div>
                  </div>

                  <div className="guide-step-card">
                    <span className="guide-step-num">3</span>
                    <div className="guide-step-body">
                      <h4>切换主账号或一键多开窗口</h4>
                      <p>
                        在任意可用账号卡片上点击「切换主账号」可立即写入官方主窗凭证（勾选自动重启后会平滑重启主窗生效）；点击「新开窗」则会以隔离环境启动一个独立多开副窗，并自动继承主窗布局与历史会话。
                      </p>
                    </div>
                  </div>
                </div>

                <div className="guide-next-bar">
                  <span>建议继续阅读下一章，了解 Zero-Proxy 与 Local-First 安全架构边界与日常使用须知。</span>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => setActiveSection('risk')}
                  >
                    <ShieldCheck size={13} />
                    <span>阅读安全架构须知</span>
                  </button>
                </div>
              </div>
            )}

            {currentSection === 'risk' && (
              <div className="guide-article">
                <div className="guide-section-head">
                  <ShieldCheck size={18} color="var(--accent-primary)" />
                  <div>
                    <h3>安全架构与合规使用须知（Zero-Proxy &amp; Local-First）</h3>
                    <p>
                      本工具坚持本地优先、零篡改与只读统计原则，以下为架构边界与多窗日常使用说明。
                    </p>
                  </div>
                </div>

                <div className="guide-callout guide-callout-info">
                  <ShieldCheck size={17} style={{ flexShrink: 0, marginTop: 3 }} />
                  <div>
                    <strong>核心架构原则：Zero-Proxy &amp; Local-First</strong>
                    <p>
                      GravityHub 仅在本地隔离多窗配置目录、通过操作系统凭据库切换用户自有账号，并以只读模式读取本地 SQLite 用量统计数据库。本工具<strong>绝不篡改官方客户端二进制文件</strong>、<strong>绝不提取转发 OAuth Token</strong>，所有本地账号凭据与 2FA 密钥均采用 <strong>AES-256-GCM</strong> 加密保管。
                    </p>
                  </div>
                </div>

                <div className="guide-risk-grid">
                  <div className="guide-risk-card is-info">
                    <div className="guide-risk-head">
                      <span className="badge badge-info">架构边界</span>
                      <h4>仅调用官方原生桌面端与 CLI</h4>
                    </div>
                    <p>
                      推荐通过官方 Antigravity 桌面客户端、原生 ACP 协议或 <code>agy -p</code> 无头模式完成日常开发任务，在标准授权边界内隔离管理自有账号工作区。
                    </p>
                  </div>

                  <div className="guide-risk-card is-info">
                    <div className="guide-risk-head">
                      <span className="badge badge-info">环境隔离</span>
                      <h4>Windows 端 CLI 与独立副窗隔离</h4>
                    </div>
                    <p>
                      Windows 版 <code>agy</code> CLI 启动时读取系统凭据库，与 Antigravity 主窗共享同一登录态（切换同步生效）。如需并行运行第二自有账号，请启动独立的桌面副窗（<code>slot-1</code>），各副窗配置目录与凭据完全隔离。
                    </p>
                  </div>

                  <div className="guide-risk-card is-warn">
                    <div className="guide-risk-head">
                      <span className="badge badge-warn">网络配置</span>
                      <h4>保持系统代理出口一致性</h4>
                    </div>
                    <p>
                      本机开启系统级 TUN 代理时，桌面主窗与副窗（日常建议控制在 <strong>1～2 个窗口</strong>）统一走系统 TUN 即可，请勿同时混配应用层 HTTP 代理以免子进程路由分裂；建议选用稳定、受支持地区的自有网络节点，避免单次会话中途跨区切换。
                    </p>
                  </div>

                  <div className="guide-risk-card is-warn">
                    <div className="guide-risk-head">
                      <span className="badge badge-warn">频率控制</span>
                      <h4>避免高频手动刷新与固定周期预热</h4>
                    </div>
                    <p>
                      后台已内置低频配额巡检与缓存策略，日常无需高频连点「刷新配额」。若在设置中开启「7 天周重置预热」，请保持随机错峰间隔并仅串行执行，避免短周期并发请求。
                    </p>
                  </div>

                  <div className="guide-risk-card is-info">
                    <div className="guide-risk-head">
                      <span className="badge badge-info">状态处置</span>
                      <h4>账号受限或需验证时的处理方式</h4>
                    </div>
                    <p>
                      当检测到账号处于 <code>服务条款受限</code> 或 <code>需完成验证</code> 状态时，调度器会自动将其沉底并停止自动切换。请勿反复尝试重登，点击卡片上的官方链接按正规流程完成验证或申诉即可。
                    </p>
                  </div>
                </div>

                <div className="guide-callout guide-callout-info">
                  <Lock size={16} style={{ flexShrink: 0, marginTop: 3 }} />
                  <div>
                    <strong>凭据与 JSON 导出安全须知</strong>
                    <p>
                      导出的账号 JSON 包含可直接刷新登录态的 OAuth <code>refresh_token</code>（以及若勾选导出则包含 2FA 密钥）。请仅在个人受信任设备间加密传输，用后及时清理临时文件，切勿上传至公开网盘、代码仓库或公共群聊。
                    </p>
                  </div>
                </div>
              </div>
            )}

            {currentSection === 'workspace' && (
              <div className="guide-article">
                <div className="guide-section-head">
                  <Monitor size={18} color="var(--accent-primary)" />
                  <div>
                    <h3>工作台与多窗口调度</h3>
                    <p>在一块面板里统一掌握官方主窗、多开独立副窗以及全部账号余量。</p>
                  </div>
                </div>

                <div className="guide-block">
                  <h4>官方主窗与独立副窗的区别</h4>
                  <p>
                    <strong>主账号窗口</strong>对应你直接启动的官方 Antigravity 客户端；<strong>多开窗口（副窗）</strong>由 GravityHub 以独立配置与隔离凭据目录启动，既保证不同窗口登录互不串号，又能共享历史会话列表与侧边栏布局。
                  </p>
                  <p>
                    主窗未运行时卡片会以虚线边框并标注「未运行」，你依然可以直接点「换号」提前写好凭据，下次启动客户端即生效；点击「刷新窗口」可随时手动立即复核实时窗口进程。
                  </p>
                </div>

                <div className="guide-block">
                  <h4>低余量自动切号与空闲点保护</h4>
                  <p>
                    开启「低余量自动切号」并选好阈值（推荐 <code>8%</code>）后，当某个窗口当前账号 5 小时窗口余量跌破阈值时，调度器会自动挑选全模型高余量空闲号准备接替。
                  </p>
                  <p>
                    <strong>绝不中途打断对话</strong>：若该窗口当前正处于模型生成中，系统会先挂起为「本轮结束后自动切换」，等对话完全进入空闲态才平滑完成切换，保护正在执行的任务不断流。
                  </p>
                </div>

                <div className="guide-block">
                  <h4>彻底移除账号与防复活标记</h4>
                  <p>
                    点击账号卡片右下角的删除按钮执行真删除后，本机会立即抹除该账号的 OAuth 凭证并写入防恢复删除标记，避免日后扫描本地历史配置或执行多设备同步时把已删账号重新拉回。若未来确实需要重新使用，再次通过「添加账号」导入即可自动解除标记。
                  </p>
                </div>
              </div>
            )}

{currentSection === 'sync' && (
              <div className="guide-article">
                <div className="guide-section-head">
                  <BarChart3 size={18} color="var(--accent-primary)" />
                  <div>
                    <h3>用量统计、2FA 验证器与多设备同步</h3>
                    <p>清晰掌控每一次请求的 Token 成本，并在多台个人设备间安全同步账号库。</p>
                  </div>
                </div>

                <div className="guide-block">
                  <h4>用量与请求记录</h4>
                  <p>
{'「用量与费用」与「请求记录」会以只读模式汇总本地桌面端与 CLI 的对话数据库记录，精确拆分输入、缓存读取（含缓存命中率）、输出与思考 Token，并计算首字耗时（TTFT）与平均输出速度。'}
                  </p>
                </div>

                <div className="guide-block">
                  <h4 style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
                    <KeyRound size={15} color="var(--accent-primary)" />
                    <span>内置离线 2FA 验证器</span>
                  </h4>
                  <p>
                    点击每个账号卡片上的钥匙图标，或进入顶部「2FA 工具」页，可安全加密保管 TOTP 密钥与恢复备份码，离线生成实时 6 位动态验证码并一键复制，完全不依赖外部云端验证器。
                  </p>
                </div>

                <div className="guide-block">
                  <h4>多设备端到端加密同步（可选功能）</h4>
                  <p>
                    若仅在单台电脑使用，无需配置任何同步项即可完整使用全部功能。若你有两台及以上个人设备需要同步账号库与用量记录，可在「设置」页按需选择：
                  </p>
                  <ul>
                    <li>
                      <strong>局域网 / 内网直连同步</strong>：填写对端设备 IP 与配对同步码，数据在局域网内端到端加密直传。
                    </li>
                    <li>
                      <strong>自建云端中继同步</strong>：部署你自己的中继服务后填入中继地址与自定义同步码，所有同步数据在离开本机前已完成端到端加密，中继端无法解密原始内容。
                    </li>
                  </ul>
                </div>

                <div className="guide-callout guide-callout-ok">
                  <CheckCircle2 size={16} style={{ flexShrink: 0, marginTop: 3 }} />
                  <div>
                    <strong>托盘驻留与快捷面板小技巧</strong>
                    <p>
                      关闭主窗口默认最小化到系统托盘持续守护；<strong>左键单击</strong>托盘图标可弹出紧凑快捷状态面板，快速看余量、切主号、复制 2FA 验证码；<strong>双击</strong>托盘图标或点击快捷面板右上角展开按钮可立即呼出主窗口。
                    </p>
                  </div>
                </div>

                <div className="guide-footnote">
                  <Info size={13} />
                  <span>提示：按键盘 ESC 键可随时关闭本指南窗口，后续随时可点击顶部标题栏「使用指南」再次查阅。</span>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
