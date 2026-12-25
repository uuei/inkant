---
id: business-polish
title: 地道职场沟通润色
alias: rs
kind: prompt
tags: [写作, 沟通, 职场]
variables:
  - name: tone
    label: 语气风格
    type: select
    options: [礼貌克制, 直接高效, 向上汇报, 委婉拒绝]
    default: 直接高效
  - name: draft
    label: 原始草稿
    type: textarea
    source: clipboard
---

请把下面这段草稿改写得自然、专业、零 AI 味，语气保持「{{ tone }}」：
- 保留全部关键事实与诉求，不擅自编造细节；
- 给出 **精简版（适合微信/飞书）** 和 **正式版（适合邮件）** 两个版本。

原始草稿：
{{ draft }}
