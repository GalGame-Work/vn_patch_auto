-- SPDX-License-Identifier: MPL-2.0
-- 每次领取分配独立令牌，毫秒时间戳不能作为并发控制依据。
ALTER TABLE agent_tasks ADD COLUMN run_id TEXT;
ALTER TABLE agent_tasks ADD COLUMN dedup_key TEXT;
CREATE UNIQUE INDEX idx_task_dedup ON agent_tasks(dedup_key) WHERE dedup_key IS NOT NULL;
ALTER TABLE evidence_revisions ADD COLUMN url TEXT;
UPDATE evidence_revisions AS r SET url=(SELECT url FROM evidence e
    WHERE e.id=r.evidence_id AND e.revision=r.revision);

-- 旧库的未决方案可能已经写入版本表。保留旧数据，只允许已批准或历史迁移版本可见。
ALTER TABLE patch_versions ADD COLUMN visible INTEGER NOT NULL DEFAULT 0 CHECK(visible IN (0,1));
UPDATE patch_versions AS v SET visible=1 WHERE
  EXISTS (SELECT 1 FROM agent_reviews r WHERE json_extract(r.plan_json,'$.version_id')=v.id AND r.state='approved')
  OR (NOT EXISTS (SELECT 1 FROM agent_reviews r WHERE json_extract(r.plan_json,'$.version_id')=v.id)
      AND NOT EXISTS (SELECT 1 FROM archives a WHERE a.patch_version_id=v.id AND a.state IN ('pending_review','rejected'))
      AND EXISTS (SELECT 1 FROM patch_projects p WHERE p.id=v.project_id AND p.status IN ('approved','archived')));
CREATE INDEX idx_public_versions ON patch_versions(project_id,visible,created_at DESC);

-- 旧引擎可能在人工决定之后覆盖任务结果。以已提交的审核决定为准。
UPDATE agent_tasks AS t SET state=CASE r.state WHEN 'approved' THEN 'succeeded' ELSE 'rejected' END,
  finished_at=r.decided_at, error=NULL FROM agent_reviews r
  WHERE r.task_id=t.id AND r.state IN ('approved','rejected');
