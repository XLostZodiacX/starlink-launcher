# คู่มือ Starlink Launcher (สำหรับแอดมิน)

ทุกคำสั่งในคู่มือนี้ให้พิมพ์ใน **cmd** โดยเปิด cmd ที่โฟลเดอร์ `Desktop\New Starlink Launcher`
(วิธีเปิด: เข้าโฟลเดอร์ใน File Explorer แล้วพิมพ์ `cmd` ในช่อง address bar ด้านบนแล้วกด Enter)

---

## ภาพรวม: ของอยู่ที่ไหนบ้าง

| ของ | อยู่ที่ |
|---|---|
| โค้ด launcher | `Desktop\New Starlink Launcher` และบน GitHub: https://github.com/XLostZodiacX/starlink-launcher |
| ตัวที่ build เสร็จแล้ว (.exe / .dmg) | หน้า Releases: https://github.com/XLostZodiacX/starlink-launcher/releases |
| ความคืบหน้าของการ build | https://github.com/XLostZodiacX/starlink-launcher/actions |
| server API | `Desktop\StarlinkLauncher\api` (ต้องอัปขึ้นเครื่อง server เอง) |
| คำแนะนำตอนเกม error (crash assistant) | `server\crash_rules.json` → อัปไปไว้ที่ `api/launcher/` บน server |
| กุญแจเซ็นไฟล์อัปเดต | `%USERPROFILE%\.tauri\starlink.key` **ห้ามแชร์ ห้ามหาย** ถ้าหาย ผู้เล่นทุกคนจะอัปเดตอัตโนมัติไม่ได้อีกเลย ควรสำรองไฟล์นี้เก็บไว้ |

การอัปเดตทำงานแบบนี้:
คุณ push tag → GitHub build ตัว Windows และ Mac ให้ → สร้างหน้า Release → launcher ของผู้เล่นถาม server ว่ามีเวอร์ชันใหม่ไหม → server ส่งต่อไปถาม GitHub → launcher โหลดตัวใหม่แล้วติดตั้งเอง

---

## ส่วนที่ 1: ตั้งค่าครั้งแรก (ทำครั้งเดียว)

### ☐ 1.1 ใส่กุญแจเซ็นไฟล์ลง GitHub

```
type %USERPROFILE%\.tauri\starlink.key | "C:\Program Files\GitHub CLI\gh.exe" secret set TAURI_SIGNING_PRIVATE_KEY -R XLostZodiacX/starlink-launcher
```

ถ้าตอนสร้าง key เคยตั้งรหัสผ่านไว้ ให้รันบรรทัดนี้ด้วย แล้วพิมพ์รหัสตอนมันถาม:

```
"C:\Program Files\GitHub CLI\gh.exe" secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD -R XLostZodiacX/starlink-launcher
```

เช็คว่าใส่แล้ว:

```
"C:\Program Files\GitHub CLI\gh.exe" secret list -R XLostZodiacX/starlink-launcher
```

ต้องเห็น `TAURI_SIGNING_PRIVATE_KEY` ในรายการ

### ☐ 1.2 ออก release แรก (v2.0.5)

ทำตาม **ส่วนที่ 2** ด้านล่าง

### ☐ 1.3 อัป server หลังจาก release แรก build ผ่านแล้วเท่านั้น

1. เอาไฟล์ `Desktop\StarlinkLauncher\api\index.js` ไปทับไฟล์เดิมบน server
2. เอาไฟล์ `Desktop\New Starlink Launcher\server\crash_rules.json` ไปไว้ที่ `api/launcher/` บน server
3. restart API
4. เช็คโดยเปิด http://119.10.136.168:6600/launcher/latest.json ในเบราว์เซอร์ ต้องเด้งไปที่ GitHub แล้วเห็นข้อความที่มีเลขเวอร์ชันล่าสุด

ทำไมต้องรอให้ build ผ่านก่อน: ถ้ายังไม่มี release บน GitHub ลิงก์จะ 404 และผู้เล่นจะไม่ได้อัปเดต (เกมไม่พัง แต่จะไม่อัปเดต)

---

## ส่วนที่ 2: ออกเวอร์ชันใหม่ (ทำทุกครั้งที่แก้ launcher)

### ขั้นที่ 1: เปลี่ยนเลขเวอร์ชัน 2 ที่ ให้เป็นเลขเดียวกัน

- `src-tauri\tauri.conf.json` บรรทัด `"version": "2.0.4"` → `"version": "2.0.5"`
- `src-tauri\Cargo.toml` บรรทัด `version = "2.0.4"` → `version = "2.0.5"`

เลขต้อง**มากกว่า**เวอร์ชันเดิมเสมอ ไม่อย่างนั้นผู้เล่นจะไม่อัปเดต

### ขั้นที่ 2: ส่งขึ้น GitHub

เปลี่ยน `2.0.5` เป็นเลขเวอร์ชันของคุณ:

```
git add -A
git commit -m "2.0.5"
git tag v2.0.5
git push
git push --tags
```

ตัว `v` ข้างหน้า tag จำเป็น ถ้าไม่ใส่จะไม่ build

### ขั้นที่ 3: รอ build แล้วเช็คผล

เปิด https://github.com/XLostZodiacX/starlink-launcher/actions

| เห็น | ความหมาย |
|---|---|
| 🟡 วงกลมเหลือง | กำลัง build รอประมาณ 15-20 นาที |
| ✅ ถูกสีเขียว | เสร็จแล้ว ไปดูที่หน้า Releases จะมีไฟล์ `.exe`, `.dmg` และ `latest.json` |
| ❌ กากบาทสีแดง | build ไม่ผ่าน ดู **ส่วนที่ 4** |

### ขั้นที่ 4: จบแล้ว

ผู้เล่นจะอัปเดตเองตอนเปิด launcher ครั้งถัดไป ไม่ต้องอัปอะไรขึ้น server

---

## ส่วนที่ 3: งานอื่น ๆ ที่ไม่ต้องออกเวอร์ชันใหม่

### เพิ่มหรือแก้คำแนะนำตอน error (crash assistant)
1. แก้ไฟล์ `server\crash_rules.json`
2. อัปไฟล์นี้ไปที่ `api/launcher/` บน server
3. ใช้ได้ทันที ไม่ต้อง build ใหม่ และไม่ต้อง restart

### ดู error ที่ผู้เล่นส่งมา
อยู่บน server ที่ `api/reports/ERR-xxxxxx.log` ผู้เล่นจะบอกรหัส ERR มา ให้เปิดไฟล์ตามรหัสนั้น

### เปลี่ยนมอดหรือเวอร์ชัน NeoForge
แก้ฝั่ง server (`api/instance/` และ `api/config.json`) เหมือนเดิม ไม่เกี่ยวกับ launcher

---

## ส่วนที่ 4: ถ้ามีปัญหา

| อาการ | วิธีแก้ |
|---|---|
| build แดง และ log บอกเรื่อง `TAURI_SIGNING_PRIVATE_KEY` | ยังไม่ได้ใส่ secret ให้ทำข้อ 1.1 แล้วดูวิธี build ซ้ำด้านล่าง |
| build แดงด้วยเหตุผลอื่น | กดเข้าไปดูที่ job ที่แดง แล้วก๊อป log ส่วนที่เป็นสีแดงไปให้ Claude |
| `git push` ขึ้นว่า rejected | รัน `git pull` ก่อน แล้วค่อย push ใหม่ |
| ลืมเปลี่ยนเลขเวอร์ชัน แต่ติด tag ไปแล้ว | ดูวิธี build ซ้ำด้านล่าง |
| ผู้เล่นไม่อัปเดต | เปิด http://119.10.136.168:6600/launcher/latest.json ดูว่าเลขเวอร์ชันเป็นตัวใหม่ไหม ถ้าไม่ใช่ แปลว่า server ยังไม่ได้อัป `index.js` (ข้อ 1.3) |

### วิธี build ซ้ำ (ลบ tag เดิมแล้วติดใหม่)
แก้ปัญหาให้เสร็จก่อน แล้วรัน (เปลี่ยนเลขให้ตรง):

```
git tag -d v2.0.5
git push origin :refs/tags/v2.0.5
git add -A
git commit -m "fix 2.0.5"
git tag v2.0.5
git push
git push --tags
```

ถ้าหน้า Releases มี release ของ tag นั้นค้างอยู่ ให้ลบในเว็บก่อน (เข้าไปที่ release นั้น → ไอคอนถังขยะ)

---

## ส่วนที่ 5: บอกผู้เล่น Mac

> 1. โหลดไฟล์ `.dmg` จาก https://github.com/XLostZodiacX/starlink-launcher/releases/latest
> 2. เปิดไฟล์ แล้วลาก Starlink Launcher ไปใส่โฟลเดอร์ Applications
> 3. เปิดครั้งแรก Mac จะเตือนว่าไม่รู้จักผู้พัฒนา ให้ไปที่ **System Settings → Privacy & Security** เลื่อนลงไปแล้วกด **Open Anyway**
> 4. ครั้งต่อไปเปิดได้ปกติ และ launcher จะอัปเดตตัวเอง

ถ้าขึ้นว่า **"แอปเสียหาย (is damaged)"** ให้เปิด Terminal แล้วพิมพ์:
```
xattr -cr "/Applications/Starlink Launcher.app"
```

ผู้เล่น Windows คนใหม่ ให้โหลดไฟล์ `.exe` จากลิงก์เดียวกัน

---

## ข้อควรรู้

- ระบบ Mac ยังไม่เคยลองกับเครื่องจริง ให้ผู้เล่น Mac คนหนึ่งลองตั้งแต่ติดตั้งจนเข้าเกมก่อนประกาศให้ทุกคนใช้
- repo นี้เป็น public ใครก็อ่านโค้ดได้ ห้ามใส่รหัสผ่าน, key หรือ token ลงในโค้ด
- ห้าม push ไฟล์ `starlink.key` ขึ้น GitHub (`.gitignore` กันไฟล์ `.key` ไว้แล้ว แต่ระวังไว้ด้วย)
