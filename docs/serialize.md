# 直列化 (`Serialize` / `Deserialize`)

Biwa の値をバイト列にし、戻す仕組み。セーブデータ (`save-data.md`) で `Game[S]` の `S` を書くのに使う。

## 使い方

```biwa
[[serialize]]
struct MyState {
    flags: Vec[Bool],
    name: String,
    route: Route,
}

[[serialize]]
enum Route { Common, Akane(Int), Biwa { affection: Int } }
```

- struct / enum に `[[serialize]]` を付けると、コンパイラが `std::serialize::Serialize` と `Deserialize` の impl を生成する。
- すべてのフィールド (バリアントのペイロードも) が `Serialize` / `Deserialize` を満たさなければならない。満たさなければ、
  生成した impl の位置 (モジュールの末尾) で型エラーになる。
- ジェネリックな型は、型引数に制限を付けた impl になる (`impl[T: Serialize] Foo[T]: Serialize`)。
- std が実装している型: `Int` (`Uint` も。trait の impl では同じ型)・`Float`・`Bool`・`String`・`Vec[T]`・`Map[K, V]`・`Option[T]`・`Result[V, E]`。
- **直列化できないもの:** 関数・ホストの id (`UiId` など)・`Game[S]`・std の出力の値 (`CanvasObject` など)。std がこれらに `Serialize` を実装しないことで弾く。
- `std::serialize::to_bytes(value)` で `Serialized` を作り、`from_bytes(data)` で `Result[T, DeserializeError]` に戻す。

## 形式

自己記述で、フィールドとバリアントを**名前で**識別する。

```
値   := tag:u8 中身
Int (1)     := i32 (リトルエンディアン)
Float (3)   := f32 のビット列 (10 進にしないので往復で値がずれない)
Bool (4)    := u8
String (5)  := 長さ:i32 UTF-8
Struct (6)  := 個数:i32 (名前:String 値)*
Variant (7) := 名前:String 個数:i32 (名前:String 値)*     位置で書くペイロードの名前は `_0`, `_1`, ..
Seq (8)     := 個数:i32 値*
Map (9)     := 個数:i32 (キー 値)*
```

- 読む側が知らないフィールドは読み飛ばす (フィールドを足した古いセーブを、フィールドを消した新しいゲームで読める)。
- 読む側にあるフィールドが無ければ `Err` (フィールドを足した新しいゲームで古いセーブを読むと `Err`)。既定値で補う手段は後で考える。
- 値は木として辿る。同じ struct を 2 か所から指していると、戻すと別々の値になる。循環は止まらないので許さない。

## 仕組み

- 生成するのは Biwa のソースである (`compiler/src/biwac_serialize`)。パッケージの読み込み (`biwac_package_loader`) が、
  `[[serialize]]` を含むモジュールを一度構文解析して対象の型を見つけ、生成したソースをモジュールのソースの末尾に足してから
  本来の構文解析をする。以降の段は手で書いた impl と区別しない。元のソースの span は変わらない。
- 生成したコードは std の補助 (`Serializer`・`Deserializer`・`Slot`・`write`) を絶対パス (`std::serialize::..`。std の中では `package::`) で呼ぶので、
  利用者の import に依らない。
- 生成したソースは、環境変数 `BIWA_DUMP_GENERATED` を付けてビルドすると標準エラーに出る。
- 読む側は誤りを `Deserializer` の中に 1 つ覚え、以降の読み出しは既定の値を返す。生成したコードは最後に `failed()` を見て `Err` にする。
- `Slot[T]` (フィールドの値の枠) の型は生成したコードに書く (`T: Deserialize` の解決に、呼ぶ時点で型が要るため)。
  フィールドの型はソースに戻して書くので、同じモジュールで見えている名前で書かれる。

## 単相化の修正

依存パッケージの総称の trait impl (`impl[T: Serialize] Vec[T]: Serialize`) を、依存元が trait 越しに呼ぶと
単相化が失敗していた (std に初めてこの形ができた)。

- `.biwameta` に trait impl の対象型を書くとき、impl の型引数の序数の表が空で、どの型引数も序数 0 になっていた。
  impl ブロックの型引数の宣言順を序数にした。
- 単相化は、外部の impl の対象型の突き合わせの結果 (序数で作った id) を、項目の関数の combined genargs (impl ブロックのぶんが先頭)
  の同じ位置の型引数へ移すようにした。
