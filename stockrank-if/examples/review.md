# 最終予測（デモ）

架空A工業は予測終値を引き上げ、購入後の予測騰落率を引き下げます。架空B商事は見送りを提案します。架空C電機は未確認のため一次予測を維持します。

~~~json stockrank-review
{
  "schema_version": "1.1",
  "run_id": "sample-20261211",
  "snapshot_id": "r01",
  "model_label": "test-model",
  "market_summary": "接続試験用の架空データ。実際のニュース・投資判断には使用しない。",
  "reviews": [
    {
      "code": "111A0",
      "decision": "adjust",
      "target_delta_bp": 100,
      "trade_delta_bp": -20,
      "reason": "架空の上方修正。寄り付きでの織り込みを想定。",
      "sources": [
        {
          "title": "動作試験専用の架空資料",
          "url": "https://example.invalid/111A0",
          "published_at": "2026-12-11T16:00:00+09:00"
        }
      ]
    },
    {
      "code": "222B0",
      "decision": "exclude",
      "target_delta_bp": 0,
      "trade_delta_bp": 0,
      "reason": "架空の重要事象で価格の不確実性が高い。",
      "sources": [
        {
          "title": "動作試験専用の架空資料",
          "url": "https://example.invalid/222B0",
          "published_at": "2026-12-11T16:00:00+09:00"
        }
      ]
    },
    {
      "code": "333C0",
      "decision": "unverified",
      "target_delta_bp": 0,
      "trade_delta_bp": 0,
      "reason": "発表時刻の裏付けを確認できない。",
      "sources": []
    }
  ]
}
~~~
