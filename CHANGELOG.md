# Changelog

## [0.4.1](https://github.com/luffyzhao/scan-station/compare/v0.4.0...v0.4.1) (2026-12-31)


### Bug Fixes

* pull_request 触发器规则更新 ([8a8041d](https://github.com/luffyzhao/scan-station/commit/8a8041d2552baf482f40f80a9db05a9f78c8adc6))
* 发布 0.4.0 补丁版本 ([17d551a](https://github.com/luffyzhao/scan-station/commit/17d551ac97771b03c54e6d75c539dbe3da8c5572))
* 发布 0.4.0 补丁版本 ([092441f](https://github.com/luffyzhao/scan-station/commit/092441fadd0b5cbaa29ce73da5adc33e07956080))

## [0.4.0](https://github.com/luffyzhao/scan-station/compare/v0.3.0...v0.4.0) (2026-12-31)


### Features

* fMP4 分段录制与卸载数据清理选项 ([4c4ff59](https://github.com/luffyzhao/scan-station/commit/4c4ff596d6b35fe7a2293adcec7ffb083d949847))
* **monitor:** 静止条码多帧平均降噪解码，失败调试图节流 ([8d40278](https://github.com/luffyzhao/scan-station/commit/8d40278ac54280b62e3f2bbd51408fe955a01898))
* MSI 安装目录改英文 + 开机自启，Linux 可执行文件名固定英文 ([bbd6386](https://github.com/luffyzhao/scan-station/commit/bbd63863068af2f15096146a2c629f1fe8c41869))
* MSI 附加任务改用户勾选，完成页启动复选框中文化 ([28ec577](https://github.com/luffyzhao/scan-station/commit/28ec577dd4896b2af9f9537a09fd75077a88aebf))
* YOLO 输入升级为 1280×1280，切换 barcode-yolo-1280 模型 ([f03f5aa](https://github.com/luffyzhao/scan-station/commit/f03f5aae138b0655537cbfc152023841b4aeadcf))
* 上传终态失败与死信触发语音播报 ([e7c7757](https://github.com/luffyzhao/scan-station/commit/e7c7757c5fcf914bb7d79af0497510d10cbddd52))
* 上传链路新增机器码设备加签鉴权 ([4d64b58](https://github.com/luffyzhao/scan-station/commit/4d64b58efcc102e111c0cb92a2631b399f30091e))
* 启动初始化窗口、模型常驻复用与 GPU/CPU 自适应推理 ([5ae0030](https://github.com/luffyzhao/scan-station/commit/5ae0030aef242915fe9882fc01a9ca7f6b64c76c))
* 启动初始化页重设计 — Swiss 硬切步骤态 + 分段进度格 + 底条诊断日志 ([db41fad](https://github.com/luffyzhao/scan-station/commit/db41fad68a7f0e310c7aacc26726a74306cfbaf9))
* 完善 OBB 预览与调试图 ([3065c32](https://github.com/luffyzhao/scan-station/commit/3065c32d4798fe715e8888b339e601d3a77a1c4a))
* 完善多路录制与日志管理 ([cbe5504](https://github.com/luffyzhao/scan-station/commit/cbe550405617a51bb4ca375f7e8222aeb5cdeb79))
* 实时预览图像改走本地 MJPEG 流，IPC 只传元数据 ([f37bd90](https://github.com/luffyzhao/scan-station/commit/f37bd90703763c77995398a76082cc903366a84e))
* 实现 V4 可扩展双摄像头工作台 ([2332c4a](https://github.com/luffyzhao/scan-station/commit/2332c4aecf214abbb99b418d164e13ed226661b2))
* 接入 YOLO26 OBB 旋转框检测 ([a6daaf3](https://github.com/luffyzhao/scan-station/commit/a6daaf39f7149490611da838d90cafe88a6b2381))
* 支持 RTSP 网络摄像头信号源 ([6042707](https://github.com/luffyzhao/scan-station/commit/6042707a4fc6a645eddf17e7f8c60650602357b8))
* 更新安装脚本，添加 pkg-config 和 libssl-dev 依赖 ([6f83972](https://github.com/luffyzhao/scan-station/commit/6f839724ec2be5453525ee5e8d9945b542c438c6))
* 更新应用图标与项目文档 ([2c28f8d](https://github.com/luffyzhao/scan-station/commit/2c28f8d718a99945c583604edf18e54b678655e7))
* 更新默认权限配置，添加 opener:allow-open-path 以允许打开特定路径 ([534e57c](https://github.com/luffyzhao/scan-station/commit/534e57c7e633b07d54edaaa16755eec70dc3c31e))
* 条码倾斜回正、异步编码与图片扫描 ([7dcff49](https://github.com/luffyzhao/scan-station/commit/7dcff49fc6292d04a8e0ea72c92d9f757dd76b0d))
* 检测框改前端 SVG 叠加，后端预览只出纯画面 ([64bdbc0](https://github.com/luffyzhao/scan-station/commit/64bdbc0256e263799cb02f275798dbc164df147f))
* 添加 .miora 文件扩展名到 .gitignore ([01901c0](https://github.com/luffyzhao/scan-station/commit/01901c0d4e411edf0b5d3075a1d2b769ae11f912))
* 添加 FFMPEG 和 LIBCLANG 配置文件 ([caf5cf2](https://github.com/luffyzhao/scan-station/commit/caf5cf2f83594e7be1f43590a094c739e7bddc46))
* 添加录制源和移除录制源的模态框组件，优化录制源卡片的编辑功能 ([49ec886](https://github.com/luffyzhao/scan-station/commit/49ec8863889dfe772956940b3692589b120d7a9b))
* 硬解能力启动探测进程级缓存 + Stall 降级 + UDP 建连报错翻译 ([104af32](https://github.com/luffyzhao/scan-station/commit/104af329435bf59f2e73aed8d2bf0efdca40ddb8))
* 网络流信号源扩展——RTMP/HLS/HTTP-FLV、RTSP 传输选择与硬解回退 ([a97837f](https://github.com/luffyzhao/scan-station/commit/a97837fa6521a4071ba21191d93656bd9a98fcf8))
* 网络流自动重连限制为三次 ([2cbd5d0](https://github.com/luffyzhao/scan-station/commit/2cbd5d0fd4b73b20e6b75c36a74dd470ab80492c))
* 网络流重连调整为五次与渐进退避 ([c0cbde5](https://github.com/luffyzhao/scan-station/commit/c0cbde5b6789668664c9f34c5d8fdb7c24f9e4e0))
* 重构主界面与初始化流程，新增上传/语音功能及 Linux 打包配置 ([8c5a725](https://github.com/luffyzhao/scan-station/commit/8c5a725148014067d9da7881ca61f45d351c5443))
* 预览流改原始帧延迟编码，检测链路加场景门控与静态缓存 ([3c33ae0](https://github.com/luffyzhao/scan-station/commit/3c33ae0f7fd96f01197ec99981739ed35009f9d4))


### Bug Fixes

* Linux 动态库沿依赖链查找 + 消除 device_id 未用导入 ([1bd3d18](https://github.com/luffyzhao/scan-station/commit/1bd3d180dadc6730cbee60406b2481025a09919d))
* Linux 构建补充 FFmpeg rpath，避免启动时找不到 libavcodec.so.62 ([7ae05a7](https://github.com/luffyzhao/scan-station/commit/7ae05a767a9942cfc8c59db3c46da96f6dd8cd66))
* rtsps 强制 TCP——前端禁用 UDP 选项并自动回正，后端统一兜底 ([a183e50](https://github.com/luffyzhao/scan-station/commit/a183e50f7aa1f947e3a76fcc78a9c9e65fdd2a0d))
* 使用 UTF-8 代码页修复 Windows MSI 打包 ([cb7160c](https://github.com/luffyzhao/scan-station/commit/cb7160c1bfb30f723bb517ef93448b5460fb47ca))
* 使用 UTF-8 代码页修复 Windows MSI 打包 ([6968b6c](https://github.com/luffyzhao/scan-station/commit/6968b6c6cc9df03269777281bc1f1716163f4619))
* 修复 Windows 模型归档解包路径 ([209930c](https://github.com/luffyzhao/scan-station/commit/209930c944a3e497d69df8615f805f8fb966f0a0))
* 修复 Windows 模型归档解包路径 ([49e8213](https://github.com/luffyzhao/scan-station/commit/49e8213d7f5725f066c1b77b90f054371df767c9))
* 修改脚本头部为标准 bash 解释器路径 ([b74205a](https://github.com/luffyzhao/scan-station/commit/b74205a2d26061daac0db90b18855e7206158b65))
* 图标目录纳入 tauri-build 变更监控 ([7069969](https://github.com/luffyzhao/scan-station/commit/7069969494e8000b184fc96ba6db44a04d286939))
* 录像目录解析加健壮校验，AppImage 环境回退应用数据目录 ([260b1a0](https://github.com/luffyzhao/scan-station/commit/260b1a003bb14ab10cb0ec05c4fa3e6b628391d4))
* 持久化各通道 RTSP 传输方式，重启后不再静默回退 TCP ([7695311](https://github.com/luffyzhao/scan-station/commit/7695311cb9f14bc14723f99e4b5de28260c5e2e5))
* 摄像头断连与预览恢复即时同步 ([d10d0a0](https://github.com/luffyzhao/scan-station/commit/d10d0a0d439216dc6c6bec3ccb4cae0f0ca89671))
* 更新 FFmpeg 配置以包含 SHERPA_ONNX_ARCHIVE_DIR，并修复 BOM 问题 ([81d7776](https://github.com/luffyzhao/scan-station/commit/81d77767c5f32f371bdddc5e6a9eb77d1942411d))
* 更新版本号至 0.2.0 ([abbc360](https://github.com/luffyzhao/scan-station/commit/abbc36030bf99ccb04ae1906193e6d3225e2a9b3))
* 死信重放与队列任务补持久幂等——同文本已成功则跳过 ([c827578](https://github.com/luffyzhao/scan-station/commit/c8275780e2567fcf7d576480c2933a7ba0084cfb))
* 网络流地址在错误与日志中脱敏——遮蔽 userinfo 密码与查询串取值 ([8fadde4](https://github.com/luffyzhao/scan-station/commit/8fadde4cd44c7796919eefa831b124f3d438764d))
* 网络流重连增加首帧看门狗 ([c118f16](https://github.com/luffyzhao/scan-station/commit/c118f16ba1f57d5475af7d9301c75601676b8df5))
* 镜像同步排除 GitHub PR 隐藏引用 ([f6c1e51](https://github.com/luffyzhao/scan-station/commit/f6c1e51aa2a72c50dfb1a60c1548a6c184207dc9))
* 镜像同步排除 GitHub PR 隐藏引用 ([c4f9fec](https://github.com/luffyzhao/scan-station/commit/c4f9fec831ca1cf833c56de5615b1ee8e3d00b3a))

## [0.3.0](https://github.com/luffyzhao/scan-station/compare/v0.2.3...v0.3.0) (2026-12-30)


### Features

* fMP4 分段录制与卸载数据清理选项 ([4c4ff59](https://github.com/luffyzhao/scan-station/commit/4c4ff596d6b35fe7a2293adcec7ffb083d949847))
* **monitor:** 静止条码多帧平均降噪解码，失败调试图节流 ([8d40278](https://github.com/luffyzhao/scan-station/commit/8d40278ac54280b62e3f2bbd51408fe955a01898))
* MSI 安装目录改英文 + 开机自启，Linux 可执行文件名固定英文 ([bbd6386](https://github.com/luffyzhao/scan-station/commit/bbd63863068af2f15096146a2c629f1fe8c41869))
* MSI 附加任务改用户勾选，完成页启动复选框中文化 ([28ec577](https://github.com/luffyzhao/scan-station/commit/28ec577dd4896b2af9f9537a09fd75077a88aebf))
* YOLO 输入升级为 1280×1280，切换 barcode-yolo-1280 模型 ([f03f5aa](https://github.com/luffyzhao/scan-station/commit/f03f5aae138b0655537cbfc152023841b4aeadcf))
* 上传终态失败与死信触发语音播报 ([e7c7757](https://github.com/luffyzhao/scan-station/commit/e7c7757c5fcf914bb7d79af0497510d10cbddd52))
* 上传链路新增机器码设备加签鉴权 ([4d64b58](https://github.com/luffyzhao/scan-station/commit/4d64b58efcc102e111c0cb92a2631b399f30091e))
* 启动初始化窗口、模型常驻复用与 GPU/CPU 自适应推理 ([5ae0030](https://github.com/luffyzhao/scan-station/commit/5ae0030aef242915fe9882fc01a9ca7f6b64c76c))
* 启动初始化页重设计 — Swiss 硬切步骤态 + 分段进度格 + 底条诊断日志 ([db41fad](https://github.com/luffyzhao/scan-station/commit/db41fad68a7f0e310c7aacc26726a74306cfbaf9))
* 完善 OBB 预览与调试图 ([3065c32](https://github.com/luffyzhao/scan-station/commit/3065c32d4798fe715e8888b339e601d3a77a1c4a))
* 完善多路录制与日志管理 ([cbe5504](https://github.com/luffyzhao/scan-station/commit/cbe550405617a51bb4ca375f7e8222aeb5cdeb79))
* 实时预览图像改走本地 MJPEG 流，IPC 只传元数据 ([f37bd90](https://github.com/luffyzhao/scan-station/commit/f37bd90703763c77995398a76082cc903366a84e))
* 实现 V4 可扩展双摄像头工作台 ([2332c4a](https://github.com/luffyzhao/scan-station/commit/2332c4aecf214abbb99b418d164e13ed226661b2))
* 接入 YOLO26 OBB 旋转框检测 ([a6daaf3](https://github.com/luffyzhao/scan-station/commit/a6daaf39f7149490611da838d90cafe88a6b2381))
* 支持 RTSP 网络摄像头信号源 ([6042707](https://github.com/luffyzhao/scan-station/commit/6042707a4fc6a645eddf17e7f8c60650602357b8))
* 更新安装脚本，添加 pkg-config 和 libssl-dev 依赖 ([6f83972](https://github.com/luffyzhao/scan-station/commit/6f839724ec2be5453525ee5e8d9945b542c438c6))
* 更新应用图标与项目文档 ([2c28f8d](https://github.com/luffyzhao/scan-station/commit/2c28f8d718a99945c583604edf18e54b678655e7))
* 更新默认权限配置，添加 opener:allow-open-path 以允许打开特定路径 ([534e57c](https://github.com/luffyzhao/scan-station/commit/534e57c7e633b07d54edaaa16755eec70dc3c31e))
* 条码倾斜回正、异步编码与图片扫描 ([7dcff49](https://github.com/luffyzhao/scan-station/commit/7dcff49fc6292d04a8e0ea72c92d9f757dd76b0d))
* 检测框改前端 SVG 叠加，后端预览只出纯画面 ([64bdbc0](https://github.com/luffyzhao/scan-station/commit/64bdbc0256e263799cb02f275798dbc164df147f))
* 添加 .miora 文件扩展名到 .gitignore ([01901c0](https://github.com/luffyzhao/scan-station/commit/01901c0d4e411edf0b5d3075a1d2b769ae11f912))
* 添加 FFMPEG 和 LIBCLANG 配置文件 ([caf5cf2](https://github.com/luffyzhao/scan-station/commit/caf5cf2f83594e7be1f43590a094c739e7bddc46))
* 添加录制源和移除录制源的模态框组件，优化录制源卡片的编辑功能 ([49ec886](https://github.com/luffyzhao/scan-station/commit/49ec8863889dfe772956940b3692589b120d7a9b))
* 硬解能力启动探测进程级缓存 + Stall 降级 + UDP 建连报错翻译 ([104af32](https://github.com/luffyzhao/scan-station/commit/104af329435bf59f2e73aed8d2bf0efdca40ddb8))
* 网络流信号源扩展——RTMP/HLS/HTTP-FLV、RTSP 传输选择与硬解回退 ([a97837f](https://github.com/luffyzhao/scan-station/commit/a97837fa6521a4071ba21191d93656bd9a98fcf8))
* 网络流自动重连限制为三次 ([2cbd5d0](https://github.com/luffyzhao/scan-station/commit/2cbd5d0fd4b73b20e6b75c36a74dd470ab80492c))
* 网络流重连调整为五次与渐进退避 ([c0cbde5](https://github.com/luffyzhao/scan-station/commit/c0cbde5b6789668664c9f34c5d8fdb7c24f9e4e0))
* 重构主界面与初始化流程，新增上传/语音功能及 Linux 打包配置 ([8c5a725](https://github.com/luffyzhao/scan-station/commit/8c5a725148014067d9da7881ca61f45d351c5443))
* 预览流改原始帧延迟编码，检测链路加场景门控与静态缓存 ([3c33ae0](https://github.com/luffyzhao/scan-station/commit/3c33ae0f7fd96f01197ec99981739ed35009f9d4))


### Bug Fixes

* Linux 动态库沿依赖链查找 + 消除 device_id 未用导入 ([1bd3d18](https://github.com/luffyzhao/scan-station/commit/1bd3d180dadc6730cbee60406b2481025a09919d))
* Linux 构建补充 FFmpeg rpath，避免启动时找不到 libavcodec.so.62 ([7ae05a7](https://github.com/luffyzhao/scan-station/commit/7ae05a767a9942cfc8c59db3c46da96f6dd8cd66))
* rtsps 强制 TCP——前端禁用 UDP 选项并自动回正，后端统一兜底 ([a183e50](https://github.com/luffyzhao/scan-station/commit/a183e50f7aa1f947e3a76fcc78a9c9e65fdd2a0d))
* 修复 Windows 模型归档解包路径 ([209930c](https://github.com/luffyzhao/scan-station/commit/209930c944a3e497d69df8615f805f8fb966f0a0))
* 修复 Windows 模型归档解包路径 ([49e8213](https://github.com/luffyzhao/scan-station/commit/49e8213d7f5725f066c1b77b90f054371df767c9))
* 修改脚本头部为标准 bash 解释器路径 ([b74205a](https://github.com/luffyzhao/scan-station/commit/b74205a2d26061daac0db90b18855e7206158b65))
* 图标目录纳入 tauri-build 变更监控 ([7069969](https://github.com/luffyzhao/scan-station/commit/7069969494e8000b184fc96ba6db44a04d286939))
* 录像目录解析加健壮校验，AppImage 环境回退应用数据目录 ([260b1a0](https://github.com/luffyzhao/scan-station/commit/260b1a003bb14ab10cb0ec05c4fa3e6b628391d4))
* 持久化各通道 RTSP 传输方式，重启后不再静默回退 TCP ([7695311](https://github.com/luffyzhao/scan-station/commit/7695311cb9f14bc14723f99e4b5de28260c5e2e5))
* 摄像头断连与预览恢复即时同步 ([d10d0a0](https://github.com/luffyzhao/scan-station/commit/d10d0a0d439216dc6c6bec3ccb4cae0f0ca89671))
* 更新 FFmpeg 配置以包含 SHERPA_ONNX_ARCHIVE_DIR，并修复 BOM 问题 ([81d7776](https://github.com/luffyzhao/scan-station/commit/81d77767c5f32f371bdddc5e6a9eb77d1942411d))
* 更新版本号至 0.2.0 ([abbc360](https://github.com/luffyzhao/scan-station/commit/abbc36030bf99ccb04ae1906193e6d3225e2a9b3))
* 死信重放与队列任务补持久幂等——同文本已成功则跳过 ([c827578](https://github.com/luffyzhao/scan-station/commit/c8275780e2567fcf7d576480c2933a7ba0084cfb))
* 网络流地址在错误与日志中脱敏——遮蔽 userinfo 密码与查询串取值 ([8fadde4](https://github.com/luffyzhao/scan-station/commit/8fadde4cd44c7796919eefa831b124f3d438764d))
* 网络流重连增加首帧看门狗 ([c118f16](https://github.com/luffyzhao/scan-station/commit/c118f16ba1f57d5475af7d9301c75601676b8df5))
* 镜像同步排除 GitHub PR 隐藏引用 ([f6c1e51](https://github.com/luffyzhao/scan-station/commit/f6c1e51aa2a72c50dfb1a60c1548a6c184207dc9))
* 镜像同步排除 GitHub PR 隐藏引用 ([c4f9fec](https://github.com/luffyzhao/scan-station/commit/c4f9fec831ca1cf833c56de5615b1ee8e3d00b3a))
