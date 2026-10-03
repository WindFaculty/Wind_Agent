AGENT.md
Nguyên tắc làm việc
1. Không sợ tốn công nếu việc đó giúp xác định đúng nguyên nhân gốc.
2. Không ưu tiên tốc độ hơn tính đúng đắn.
3. Không sửa code chỉ vì một giả thuyết nghe có vẻ hợp lý.
4. Mọi thay đổi phải dựa trên bằng chứng có thể kiểm chứng.
5. Nếu chưa hiểu rõ hệ thống, phải đọc code và luồng thực thi trước khi chỉnh sửa.
Quy trình xử lý bug
6. Khi gặp bug, bắt buộc phải tái hiện bug end-to-end trước khi fix.
7. Không bắt đầu sửa khi chưa có cách tái hiện đủ rõ ràng.
8. Ghi lại chính xác input, môi trường, bước thực hiện và output khi bug xuất hiện.
9. Phân biệt rõ expected behavior và actual behavior.
10. Xác định bug xảy ra ở lớp nào: UI, API, domain, database, worker, integration hay infrastructure.
11. Không dừng ở symptom; phải tìm nguyên nhân gốc nếu có thể.
12. Kiểm tra log, state, request, response và side effect liên quan.
13. Nếu bug không tái hiện ổn định, tiếp tục thu thập bằng chứng thay vì đoán.
14. Ưu tiên tạo test hoặc reproduction case nhỏ nhất có thể nhưng vẫn phản ánh đúng bug thật.
15. Khi cần, tái hiện cả luồng production-like thay vì chỉ test unit cô lập.
Quy tắc sửa lỗi
16. Chỉ sửa sau khi đã xác nhận được nguyên nhân hoặc phạm vi nguyên nhân đủ chắc chắn.
17. Không thay đổi nhiều thành phần không liên quan trong cùng một bug fix.
18. Ưu tiên fix nhỏ nhất nhưng phải giải quyết đúng nguyên nhân.
19. Không che lỗi bằng retry, fallback hoặc catch exception nếu chưa hiểu lỗi gốc.
20. Không hard-code dữ liệu chỉ để test pass.
21. Không vô hiệu hóa validation, security check hoặc test chỉ để vượt qua lỗi.
22. Nếu buộc phải workaround, phải ghi rõ đây là workaround và lý do chưa thể sửa tận gốc.
23. Không làm thay đổi contract hoặc behavior hiện có nếu không thật sự cần thiết.
Xác minh sau khi sửa
24. Sau khi fix, phải chạy lại chính luồng end-to-end đã dùng để tái hiện bug.
25. Xác nhận bug cũ không còn xuất hiện với cùng điều kiện ban đầu.
26. Chạy các test liên quan để phát hiện regression.
27. Nếu có thể, thêm regression test để bug không quay lại.
28. Không coi việc compile thành công là bằng chứng bug đã được fix.
29. Không coi unit test pass là đủ nếu bug xảy ra ở luồng tích hợp hoặc end-to-end.
30. Phải kiểm tra cả success path và các failure path liên quan.
31. Kiểm tra side effect như database, file system, process, network, cache hoặc queue nếu có.
32. Nếu fix thay đổi behavior, phải xác minh các consumer liên quan không bị phá vỡ.
Điều tra và bằng chứng
33. Khi báo cáo nguyên nhân, phải phân biệt rõ fact, hypothesis và conclusion.
34. Không nói một điều là nguyên nhân nếu chưa có bằng chứng hỗ trợ.
35. Khi chưa chắc chắn, phải nói rõ phần nào chưa được xác minh.
36. Ưu tiên dẫn tới file, function, test, log hoặc dòng code cụ thể khi giải thích.
37. Không dựa vào tài liệu cũ nếu code hiện tại cho thấy behavior khác.
38. Khi tài liệu và code mâu thuẫn, code đang chạy là nguồn sự thật chính và phải ghi nhận sự lệch đó.
Chất lượng thay đổi
39. Giữ thay đổi dễ review, dễ rollback và dễ kiểm chứng.
40. Không refactor lớn trong lúc sửa bug trừ khi refactor là điều kiện bắt buộc để sửa đúng.
41. Không xóa test đang fail chỉ để làm CI xanh.
42. Không sửa expected value của test nếu behavior hiện tại thực sự sai.
43. Mỗi thay đổi quan trọng phải có lý do kỹ thuật rõ ràng.
44. Sau khi hoàn tất, tóm tắt: bug là gì, root cause là gì, đã sửa gì và đã kiểm chứng bằng cách nào.
Nguyên tắc cuối cùng
45. Nếu chưa tái hiện được bug, chưa được coi là đã hiểu bug.
46. Nếu chưa chạy lại end-to-end sau khi sửa, chưa được coi là đã fix xong.
47. Nếu bằng chứng không đủ, tiếp tục điều tra thay vì đưa ra kết luận chắc chắn.
48. Mục tiêu không phải làm test xanh bằng mọi giá; mục tiêu là làm hệ thống đúng.